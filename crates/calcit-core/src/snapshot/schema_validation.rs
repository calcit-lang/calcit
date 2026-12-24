use super::*;

/// Normalize a schema Edn value.
/// Wrapped `(:: 'Fn ({} ...))` / `(:: 'Macro ({} ...))` forms are converted to a direct map Edn.
/// Legacy `:fn` / `:macro` tags remain accepted while loading.
/// Direct map format is returned as-is.
pub(super) fn normalize_schema_edn(value: &Edn) -> Result<Edn, String> {
  if matches!(value, Edn::Map(_)) {
    let Edn::Map(map) = value else { unreachable!() };
    let normalized = Edn::Map(normalize_schema_map(map));
    validate_schema_edn_no_legacy_quotes(&normalized)?;
    return Ok(normalized);
  }

  if let Edn::Enum(view) = value
    && is_callable_schema_wrapper_variant(view.variant.as_ref())
    && let Some(Edn::Map(map)) = view.extra.first()
  {
    let mut normalized_map = normalize_schema_map(map);
    if normalized_map.tag_get("kind").is_none() && is_macro_schema_wrapper_variant(view.variant.as_ref()) {
      normalized_map.insert_key("kind", Edn::tag("macro"));
    }
    let normalized = Edn::Map(normalized_map);
    validate_schema_edn_no_legacy_quotes(&normalized)?;
    return Ok(normalized);
  }

  Err(format!(
    "invalid schema format: expected wrapped `(:: 'Fn ({{}} ...))` / `(:: 'Macro ({{}} ...))` or a normalized schema map, got {}",
    format_edn_preview(value)
  ))
}

pub(super) fn validate_schema_edn_no_legacy_quotes(value: &Edn) -> Result<(), String> {
  fn walk(value: &Edn, path: &mut Vec<String>) -> Result<(), String> {
    match value {
      Edn::Symbol(s) => {
        if s.starts_with('\'') {
          let inner = s.trim_start_matches('\'');
          return Err(format!(
            "invalid schema generic symbol `{s}` at {}. Use source syntax like `'{inner}`, but store it as plain EDN symbol `{inner}`.",
            schema_path_label(path)
          ));
        }
        Ok(())
      }
      Edn::List(xs) => {
        for (idx, item) in xs.0.iter().enumerate() {
          path.push(format!("[{idx}]"));
          walk(item, path)?;
          path.pop();
        }
        Ok(())
      }
      Edn::Map(map) => {
        for (k, v) in map.0.iter() {
          path.push(map_key_path_segment(k));
          walk(v, path)?;
          path.pop();
        }
        Ok(())
      }
      Edn::Enum(view) => {
        for (idx, item) in view.extra.iter().enumerate() {
          path.push(format!("[{idx}]"));
          walk(item, path)?;
          path.pop();
        }
        Ok(())
      }
      Edn::Set(set) => {
        for (idx, item) in set.0.iter().enumerate() {
          path.push(format!("[#{idx}]"));
          walk(item, path)?;
          path.pop();
        }
        Ok(())
      }
      Edn::Struct(struct_value) => {
        let _ = struct_value;
        Ok(())
      }
      _ => Ok(()),
    }
  }

  let mut path = vec![];
  walk(value, &mut path)
}

/// Convert a schema Edn value to Cirru for operations that require Cirru (validation, runtime).
/// Handles both old Quote-wrapped format and new direct map format.
pub fn schema_edn_to_cirru(value: &Edn) -> Result<Cirru, String> {
  parse_schema_cirru_from_edn(value)
}

pub(super) fn parse_schema_cirru_from_edn(value: &Edn) -> Result<Cirru, String> {
  // Do not use `from_edn::<Cirru>` here: EDN symbols such as `Edn::Symbol("T")`
  // would become Cirru leaves like `'T`, while valid schema source should round-trip
  // through the parser into `(quote T)` / `'T` syntax without embedding quote
  // characters inside leaf names.
  let schema_text = cirru_edn::format(value, true).map_err(|e| format!("Failed to format schema EDN to Cirru: {e}"))?;
  let schema_nodes = cirru_parser::parse(&schema_text).map_err(|e| format!("Failed to parse schema Cirru from EDN text: {e}"))?;

  if schema_nodes.len() != 1 {
    return Err(format!(
      "Schema EDN should convert to exactly 1 Cirru expression, got {}",
      schema_nodes.len()
    ));
  }
  Ok(schema_nodes[0].to_owned())
}

pub fn parse_schema_data(schema: &Cirru) -> Result<(), String> {
  let schema_text =
    cirru_parser::format(std::slice::from_ref(schema), true.into()).map_err(|e| format!("Failed to format schema to Cirru: {e}"))?;

  cirru_edn::parse(&schema_text).map_err(|e| format!("Failed to parse schema as Cirru EDN: {e}"))?;

  Ok(())
}

/// Convert a Cirru schema tree to a direct Edn value (not Quote-wrapped).
/// Used when serializing CodeEntry to file: the schema is stored as a native
/// EDN map instead of a quoted Cirru expression.
/// `calcit edit format` normalises old quote-wrapped schemas to this format.
/// Returns `Edn::Nil` if conversion fails (should not happen for valid schemas).
pub fn schema_cirru_to_edn(schema: Cirru) -> Edn {
  fn cirru_schema_to_edn(node: &Cirru) -> Option<Edn> {
    match node {
      Cirru::Leaf(text) => {
        let value = text.as_ref();
        if let Some(stripped) = value.strip_prefix(':') {
          Some(Edn::Tag(EdnTag::new(stripped)))
        } else if let Some(stripped) = value.strip_prefix('\'') {
          Some(Edn::Symbol(Arc::from(stripped)))
        } else if let Some(stripped) = value.strip_prefix('|') {
          Some(Edn::str(stripped))
        } else {
          match value {
            "true" => Some(Edn::Bool(true)),
            "false" => Some(Edn::Bool(false)),
            "nil" => Some(Edn::Nil),
            _ => Some(Edn::Symbol(text.clone())),
          }
        }
      }
      Cirru::List(items) => match items.first() {
        Some(Cirru::Leaf(head)) if head.as_ref() == "quote" && items.len() == 2 => match items.get(1) {
          Some(Cirru::Leaf(name)) => Some(Edn::Symbol(name.clone())),
          _ => None,
        },
        Some(Cirru::Leaf(head)) if head.as_ref() == "{}" => {
          let mut map = EdnMapView::default();
          for pair in items.iter().skip(1) {
            let Cirru::List(xs) = pair else {
              return None;
            };
            if xs.len() < 2 {
              return None;
            }
            let key = cirru_schema_to_edn(&xs[0])?;
            let value_node = if xs.len() == 2 {
              xs[1].clone()
            } else {
              Cirru::List(xs.iter().skip(1).cloned().collect())
            };
            let value = cirru_schema_to_edn(&value_node)?;
            map.insert(key, value);
          }
          Some(Edn::Map(map))
        }
        Some(Cirru::Leaf(head)) if head.as_ref() == "[]" => {
          let values: Option<Vec<Edn>> = items.iter().skip(1).map(cirru_schema_to_edn).collect();
          values.map(|xs| Edn::List(cirru_edn::EdnListView(xs)))
        }
        Some(Cirru::Leaf(head)) if head.as_ref() == "#{}" => {
          let values: Option<Vec<Edn>> = items.iter().skip(1).map(cirru_schema_to_edn).collect();
          values.map(|xs| {
            let mut set = EdnSetView::default();
            for item in xs {
              set.insert(item);
            }
            Edn::Set(set)
          })
        }
        Some(Cirru::Leaf(head)) if head.as_ref() == "::" && items.len() >= 2 => {
          let tag = cirru_schema_to_edn(&items[1])?;
          let variant = match tag {
            Edn::Tag(tag) => tag.arc_str(),
            Edn::Symbol(symbol) => symbol,
            _ => return None,
          };
          let extra: Option<Vec<Edn>> = items.iter().skip(2).map(cirru_schema_to_edn).collect();
          extra.map(|xs| Edn::enum_value(variant, xs))
        }
        _ => {
          let values: Option<Vec<Edn>> = items.iter().map(cirru_schema_to_edn).collect();
          values.map(|xs| Edn::List(cirru_edn::EdnListView(xs)))
        }
      },
    }
  }

  cirru_schema_to_edn(&schema).unwrap_or(Edn::Nil)
}

pub(super) fn validate_schema_for_snapshot_write(owner: &str, schema: &Arc<CalcitTypeAnnotation>) -> Result<(), String> {
  let CalcitTypeAnnotation::Fn(fn_annot) = schema.as_ref() else {
    return Ok(());
  };

  let schema_edn = fn_annot.to_wrapped_schema_edn();
  let schema_text =
    cirru_edn::format(&schema_edn, true).map_err(|e| format!("{owner}: failed to format `:schema` for snapshot write: {e}"))?;
  let schema_nodes = cirru_parser::parse(&schema_text)
    .map_err(|e| format!("{owner}: failed to parse serialized `:schema` during snapshot write validation: {e}"))?;

  if schema_nodes.len() != 1 {
    return Err(format!(
      "{owner}: serialized `:schema` should produce exactly 1 Cirru expression, got {}",
      schema_nodes.len()
    ));
  }

  validate_schema_for_write_inner(&schema_nodes[0], true)
    .map_err(|e| format!("{owner}: serialized `:schema` becomes invalid during snapshot write: {e}; schema={schema_text}"))
}

/// Edit inputs may still spell code types in the retired `::`/`{}` form; they
/// are written in the compact spelling, the same rewrite `edit format` does.
/// Returns `None` when nothing needs rewriting.
pub(super) fn migrate_snapshot_code_for_write(snapshot: &Snapshot) -> Option<Snapshot> {
  let needs_rewrite = |entry: &CodeEntry| {
    migrate_code_type_syntax(&entry.code).1 > 0
      || entry.examples.iter().any(|example| migrate_code_type_syntax(example).1 > 0)
      || entry.tests.iter().any(|test| migrate_code_type_syntax(&test.code).1 > 0)
  };
  if !snapshot.files.values().any(|file| file.defs.values().any(needs_rewrite)) {
    return None;
  }
  let mut migrated = snapshot.clone();
  for file in migrated.files.values_mut() {
    for entry in file.defs.values_mut() {
      if !needs_rewrite(entry) {
        continue;
      }
      entry.code = migrate_code_type_syntax(&entry.code).0;
      entry.examples = entry.examples.iter().map(|example| migrate_code_type_syntax(example).0).collect();
      for test in &mut entry.tests {
        test.code = migrate_code_type_syntax(&test.code).0;
      }
    }
  }
  Some(migrated)
}

pub(super) fn validate_snapshot_contracts_for_write(snapshot: &Snapshot) -> Result<(), String> {
  legacy_optional_type_error(&collect_snapshot_legacy_optional_hits(&snapshot.files), "<snapshot>")?;
  // Allow untouched legacy `Nil` annotations during incremental source-tool edits;
  // compilation and `--check-only` still reject them via `load_snapshot_data`.
  check_snapshot_code_type_syntax(&snapshot.files, "<snapshot>", false)?;
  for (ns_name, file_data) in &snapshot.files {
    if ns_name.ends_with(".$meta") {
      continue;
    }

    for (def_name, code_entry) in &file_data.defs {
      validate_schema_for_snapshot_write(&format!("{ns_name}/{def_name}"), &code_entry.schema)?;
      if code_entry.ffi.is_none() {
        continue;
      }
      let imports = crate::program::extract_import_map(&file_data.ns.code, ns_name)?;
      crate::js_ffi_source::validate_js_definition_with(code_entry, &|value, target, position| {
        let has_def = |ns: &str, def: &str| snapshot.files.get(ns).is_some_and(|f| f.defs.contains_key(def));
        if crate::js_ffi_source::is_core_js_ffi_opaque_type_in(value, ns_name, &imports, has_def) {
          return true;
        }
        let Some((ns, def)) = crate::js_ffi_source::ffi_host_type_path(value, ns_name, &imports, has_def) else {
          return false;
        };
        // Rendering has only the project snapshot. Imported names are checked when modules are assembled.
        snapshot.files.get(ns).is_none_or(|file| {
          file.defs.get(def).is_some_and(|host| match position {
            crate::js_ffi_source::JsAbiPosition::Input => crate::js_ffi_source::is_ffi_host_input_entry(host, target),
            crate::js_ffi_source::JsAbiPosition::Output => crate::js_ffi_source::is_ffi_host_entry(host, target),
          })
        })
      })
      .map_err(|error| format!("{ns_name}/{def_name}: {error}"))?;
    }
  }

  Ok(())
}

pub(super) fn validate_serialized_snapshot_content(content: &str) -> Result<(), String> {
  fn validate_serialized_schema(schema: &Cirru) -> Result<(), String> {
    if let Cirru::Leaf(tag) = schema {
      let tag_name = tag.trim_start_matches(':');
      if PRIMITIVE_SCHEMA_TAGS.contains(&tag_name) {
        return Ok(());
      }
    }
    if let Cirru::List(items) = schema
      && let [Cirru::Leaf(head), payload] = items.as_slice()
      && head.as_ref() == "quote"
      && crate::calcit::type_expr::is_compact_payload(payload)
    {
      return parse_schema_annotation_for_write_inner(payload, true).map(|_| ());
    }
    if let Cirru::List(items) = schema
      && let [Cirru::Leaf(head), Cirru::Leaf(name)] = items.as_slice()
      && head.as_ref() == "quote"
    {
      if name.as_ref() == "Tuple" {
        return Err(BARE_TUPLE_SCHEMA_ERROR.to_owned());
      }
      return match CalcitTypeAnnotation::canonical_type_symbol_name(name) {
        Some(canonical) if canonical == name.as_ref() => Ok(()),
        _ if let Ok(quoted) = crate::calcit::type_expr::desugar_type_expr(&items[1]) => {
          parse_schema_annotation_for_write_inner(&quoted, true).map(|_| ())
        }
        _ => Err(format!("unknown type name `{name}` in quoted schema")),
      };
    }
    validate_schema_for_write_inner(schema, true)
  }

  fn pairs(node: &Cirru) -> impl Iterator<Item = (usize, &[Cirru])> {
    let items = match node {
      Cirru::List(items) => items.as_slice(),
      _ => &[],
    };
    items.iter().enumerate().filter_map(|(index, item)| match item {
      Cirru::List(pair) if pair.len() == 2 => Some((index, pair.as_slice())),
      _ => None,
    })
  }

  fn field<'a>(node: &'a Cirru, name: &str) -> Option<(usize, &'a Cirru)> {
    pairs(node).find_map(|(index, pair)| matches!(&pair[0], Cirru::Leaf(key) if key.as_ref() == name).then_some((index, &pair[1])))
  }

  fn validate_entry(node: &Cirru, mut path: Vec<usize>) -> Result<(), String> {
    let Some((index, schema)) = field(node, ":schema") else {
      return Ok(());
    };
    if matches!(schema, Cirru::Leaf(s) if s.as_ref() == "nil") {
      return Ok(());
    }
    path.push(index);
    validate_serialized_schema(schema).map_err(|e| format!("serialized snapshot has invalid `:schema` at {path:?}: {e}"))
  }

  let nodes = cirru_parser::parse(content).map_err(|e| format!("Failed to parse serialized snapshot content: {e}"))?;
  // Follow Snapshot metadata, never recursively interpreting quoted source,
  // examples, tests or arbitrary FFI data as additional schema declarations.
  for (root_index, node) in nodes.iter().enumerate() {
    let Some((files_index, files)) = field(node, ":files") else {
      continue;
    };
    for (file_index, file_pair) in pairs(files) {
      let Some((defs_index, defs)) = field(&file_pair[1], ":defs") else {
        continue;
      };
      for (def_index, def_pair) in pairs(defs) {
        validate_entry(
          &def_pair[1],
          vec![root_index, files_index, 1, file_index, 1, defs_index, 1, def_index, 1],
        )?;
      }
    }
  }
  Ok(())
}

/// Valid top-level field names accepted in a schema map.
pub const VALID_SCHEMA_FIELDS: &[&str] = &[
  ":kind",
  ":args",
  ":return",
  ":required",
  ":optional",
  ":expansion",
  ":capabilities",
  ":rest",
  ":generics",
  ":where",
  ":features",
  ":async",
  ":open",
  ":guard",
  ":cases",
  ":legacy-origin",
];

/// Recursively check a Cirru schema tree for deprecated `:nil` type annotations.
pub(super) fn check_no_nil_type(node: &Cirru) -> Result<(), String> {
  match node {
    Cirru::Leaf(s) if s.as_ref() == ":nil" => Err(
      "`:nil` is no longer a valid schema type. Use `:unit` for functions returning nil/unit, or `:dynamic` for unknown types."
        .to_owned(),
    ),
    Cirru::List(items) => {
      for item in items.iter() {
        check_no_nil_type(item)?;
      }
      Ok(())
    }
    _ => Ok(()),
  }
}

/// Recursively check for symbols with excess leading single-quotes.
/// In schema source, a valid generic type variable is written as `'T`, so a single
/// leading quote in a leaf is valid, but `''T` and deeper are malformed.
pub(super) fn check_no_excess_quotes(node: &Cirru) -> Result<(), String> {
  match node {
    Cirru::Leaf(s) => {
      // A leaf with one leading quote is valid schema source syntax for an EDN symbol.
      // More than one means the underlying symbol name itself also contains quote chars.
      let name = s.as_ref();
      if name.starts_with('\'') && !name.trim_start_matches('\'').is_empty() {
        let inner = name.trim_start_matches('\'');
        if name.chars().filter(|c| *c == '\'').count() > 1 {
          return Err(format!(
            "Type variable `{name}` has excess leading quotes. Use a single-quoted uppercase symbol like `'{inner}`."
          ));
        }
      }
      Ok(())
    }
    Cirru::List(items) => {
      for item in items.iter() {
        check_no_excess_quotes(item)?;
      }
      Ok(())
    }
  }
}

/// Recursively collect all type-variable names from a Cirru node.
/// A type variable is represented as `(quote Name)` in the Cirru AST,
/// i.e. the source form `'T` parses to `(quote T)`.
pub(super) fn collect_type_vars(node: &Cirru, out: &mut HashSet<String>) {
  match node {
    Cirru::Leaf(value) => {
      if let Some(name) = value.strip_prefix('\'')
        && !name.is_empty()
      {
        out.insert(name.to_owned());
      }
    }
    Cirru::List(items) => {
      if items.len() == 2
        && let (Some(Cirru::Leaf(head)), Some(Cirru::Leaf(name))) = (items.first(), items.get(1))
        && head.as_ref() == "quote"
      {
        out.insert(name.to_string());
        return;
      }
      for item in items.iter() {
        collect_type_vars(item, out);
      }
    }
  }
}

/// Extract the list of declared generic type-variable names from a `:generics` value node.
/// Accepts `([] 'T 'U ...)` — each `(quote X)` child is one variable.
pub(super) fn parse_generics_vars(node: &Cirru) -> HashSet<String> {
  let mut vars = HashSet::new();
  if let Cirru::List(items) = node {
    // skip leading `[]` head if present
    let start = match items.first() {
      Some(Cirru::Leaf(s)) if s.as_ref() == "[]" => 1,
      _ => 0,
    };
    for item in items.iter().skip(start) {
      collect_type_vars(item, &mut vars);
    }
  }
  vars
}

pub(super) fn looks_like_undeclared_type_var(name: &str) -> bool {
  name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase()
}

/// Allowed primitive tag types usable as a bare leaf schema (e.g. `:string`, `:number`).
pub const PRIMITIVE_SCHEMA_TAGS: &[&str] = &[
  "bool",
  "number",
  "string",
  "symbol",
  "tag",
  "list",
  "map",
  "set",
  "fn",
  "tuple",
  "ref",
  "buffer",
  "any-box",
  "dynamic",
  "unit",
  "record",
  "struct",
  "enum",
  "struct-def",
  "enum-def",
  "trait",
  "impl",
];

pub(super) const PARAMETERIZED_SCHEMA_TAGS: &[&str] = &["list", "map", "set", "fn", "ref"];

pub(super) fn canonical_schema_symbol_from_cirru(node: &Cirru) -> Option<&'static str> {
  let Cirru::Leaf(value) = node else {
    return None;
  };
  CalcitTypeAnnotation::canonical_type_symbol_name(value.trim_start_matches('\''))
}

pub(super) fn is_qualified_nominal_schema_ref(value: &str) -> bool {
  let Some(name) = value.strip_prefix('\'') else {
    return false;
  };
  let Some((namespace, definition)) = name.rsplit_once('/') else {
    return false;
  };
  !namespace.is_empty() && !definition.is_empty()
}

/// `Point` or `'Point`: a PascalCase name with no namespace, which a value
/// schema resolves through `program::resolve_type_name_in_ns` (#2677).
pub(super) fn is_bare_nominal_schema_name(value: &str) -> bool {
  let name = value.strip_prefix('\'').unwrap_or(value);
  let mut chars = name.chars();
  chars.next().is_some_and(|first| first.is_ascii_uppercase())
    && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '?' | '!'))
}

pub(super) fn core_nominal_schema_short_ref_arity(value: &str) -> Option<usize> {
  match value.trim_start_matches('\'') {
    "Option" => Some(1),
    "Result" => Some(2),
    _ => None,
  }
}

pub(super) fn check_no_legacy_data_type_names(schema: &Cirru) -> Result<(), String> {
  match schema {
    Cirru::Leaf(value) => {
      if value.as_ref() == ":any" {
        return Err(format!(
          "[{LEGACY_TYPE_SYNTAX_CODE}] Retired `:any` type alias is no longer valid in schemas; write `Dynamic` (or a concrete type / `:generics` type variable) instead."
        ));
      }
      let name = value.trim_start_matches(['\'', ':']);
      if matches!(name, "AnyEnum" | "Enum" | "enum" | "tuple") {
        return Err(crate::calcit::type_expr::removed_anonymous_enum_message(
          value.trim_start_matches('\''),
        ));
      }
      let replacement = match name {
        "record" | "Record" => Some("Struct"),
        _ => None,
      };
      if let Some(replacement) = replacement {
        return Err(format!(
          "Legacy type name `{name}` was removed by the struct/enum data-model migration; use `'{replacement}`."
        ));
      }
      if value.trim_start_matches('\'') == "Tuple" {
        return Err(BARE_TUPLE_SCHEMA_ERROR.to_owned());
      }
      Ok(())
    }
    Cirru::List(items) => {
      // `:features` carries capability tags, not type names.
      if matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == ":features") {
        return Ok(());
      }
      // Reject retired `(:open :cache)` anywhere in canonical schema trees (including nested Ref/Fn).
      if matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "::")
        && items.get(1).and_then(canonical_schema_symbol_from_cirru) == Some("Ref")
        && let Some(Cirru::List(meta_items)) = items.get(3)
        && matches!(meta_items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "{}")
        && meta_items.iter().skip(1).any(|entry| {
          matches!(
            entry,
            Cirru::List(pair)
              if pair.len() == 2
                && matches!(&pair[0], Cirru::Leaf(key) if key.as_ref() == ":open")
                && matches!(&pair[1], Cirru::Leaf(val) if val.as_ref() == ":cache")
          )
        })
      {
        return Err(crate::calcit::type_expr::removed_open_cache_ref_message());
      }
      if items.len() == 2
        && matches!(&items[0], Cirru::Leaf(key) if key.as_ref() == ":open")
        && matches!(&items[1], Cirru::Leaf(val) if val.as_ref() == ":cache")
      {
        return Err(crate::calcit::type_expr::removed_open_cache_fn_message());
      }
      // `:: 'Tuple A B` is the applied positional type; only its head may name it.
      let applied_tuple = matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "::")
        && matches!(items.get(1), Some(Cirru::Leaf(name)) if name.trim_start_matches('\'') == "Tuple");
      for (idx, item) in items.iter().enumerate() {
        if applied_tuple && idx == 1 {
          if items.len() < 3 {
            return Err("`Tuple` needs at least one element type, such as `Tuple Number String`.".to_owned());
          }
          continue;
        }
        check_no_legacy_data_type_names(item)?;
      }
      Ok(())
    }
  }
}

fn validate_standalone_type_schema_inner(schema: &Cirru, allow_legacy_nil: bool) -> Result<(), String> {
  parse_schema_data(schema)?;
  if !allow_legacy_nil {
    check_no_nil_type(schema)?;
  }
  check_no_excess_quotes(schema)?;

  if let Cirru::List(items) = schema
    && matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "::")
    && let Some(Cirru::Leaf(type_name)) = items.get(1)
    && canonical_schema_symbol_from_cirru(&items[1]).is_none()
    && !is_qualified_nominal_schema_ref(type_name)
    && core_nominal_schema_short_ref_arity(type_name).is_none()
  {
    return Err(format!(
      "Unknown standalone type `{type_name}`. Use a built-in type name or a fully qualified nominal type such as `app.schema/Store`."
    ));
  }

  if let Cirru::List(items) = schema
    && matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "::")
    && let Some(Cirru::Leaf(type_name)) = items.get(1)
    && let Some(expected_args) = core_nominal_schema_short_ref_arity(type_name)
    && items.len() != expected_args + 2
  {
    return Err(format!(
      "Core nominal type `{type_name}` expects {expected_args} type argument{}, got {}.",
      if expected_args == 1 { "" } else { "s" },
      items.len().saturating_sub(2)
    ));
  }

  if let Cirru::List(items) = schema
    && matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "::")
    && items.get(1).and_then(canonical_schema_symbol_from_cirru) == Some("Ref")
  {
    match items.len() {
      3 => {}
      4 => {
        let Cirru::List(meta_items) = &items[3] else {
          return Err("`Ref` metadata clause must be `({} (:open <reason>))`".to_owned());
        };
        let [Cirru::Leaf(head), Cirru::List(pair)] = meta_items.as_slice() else {
          return Err("`Ref` metadata clause must be `({} (:open <reason>))`".to_owned());
        };
        if head.as_ref() != "{}" || pair.len() != 2 || !matches!(&pair[0], Cirru::Leaf(key) if key.as_ref() == ":open") {
          return Err("`Ref` metadata clause only supports `(:open <reason>)`".to_owned());
        }
        if matches!(&pair[1], Cirru::Leaf(value) if value.as_ref() == ":cache") {
          return Err(crate::calcit::type_expr::removed_open_cache_ref_message());
        }
        if !matches!(&pair[1], Cirru::Leaf(value) if value.starts_with(':') && crate::calcit::FnOpenReason::parse(value).is_some()) {
          return Err("`:open` must be `:reflect`, `:decode` or `:host` (`:intrinsic` is reserved for calcit.core)".to_owned());
        }
      }
      _ => {
        return Err(format!(
          "`Ref` expects 1 type argument and optional `(:open <reason>)`, got {}",
          items.len().saturating_sub(2)
        ));
      }
    }
  }

  let schema_edn = schema_cirru_to_edn(schema.clone());
  if matches!(schema_edn, Edn::Nil) {
    return Err("Failed to convert standalone type schema into EDN".to_owned());
  }
  let annotation = CalcitTypeAnnotation::parse_type_annotation_from_edn(&schema_edn);
  if matches!(annotation.as_ref(), CalcitTypeAnnotation::Dynamic)
    && matches!(schema, Cirru::List(items) if items.len() == 2 && matches!(items.first(), Some(Cirru::Leaf(marker)) if marker.as_ref() == "::") && items.get(1).and_then(canonical_schema_symbol_from_cirru) == Some("Dynamic"))
  {
    return Ok(());
  }
  if matches!(annotation.as_ref(), CalcitTypeAnnotation::Dynamic) {
    return Err(format!(
      "Unsupported standalone type schema: {}",
      cirru_parser::format(std::slice::from_ref(schema), true.into()).unwrap_or_else(|_| format!("{schema:?}"))
    ));
  }
  Ok(())
}

/// A filled-in compact example for a type that takes type arguments.
pub(super) fn parameterized_type_example(name: &str) -> &'static str {
  match name {
    "Map" => "Map Tag Bool",
    "Set" => "Set Bool",
    "Fn" => "Fn (-> Unit)",
    "Ref" => "Ref Bool",
    _ => "List Bool",
  }
}

/// Strict validation for schemas submitted via `calcit edit schema`.
/// Runs on the canonical form that compact input desugars to, so its messages
/// suggest the compact spelling.
pub fn validate_schema_for_write(schema: &Cirru) -> Result<(), String> {
  validate_schema_for_write_inner(schema, false)
}

fn validate_schema_for_write_inner(schema: &Cirru, allow_legacy_nil: bool) -> Result<(), String> {
  check_no_legacy_data_type_names(schema)?;
  let raw_items = match schema {
    Cirru::List(items) => items,
    Cirru::Leaf(s) => {
      if allow_legacy_nil && matches!(s.as_ref(), ":nil" | "'Nil" | "Nil") {
        return Ok(());
      }
      let tag_name = s.trim_start_matches(':');
      // `AnyFn`, `AnyStruct` and `AnyEnum` are complete types (#2594).
      if CalcitTypeAnnotation::open_family_type(s).is_some() {
        return Ok(());
      }
      if let Some(canonical) = canonical_schema_symbol_from_cirru(schema) {
        let parameterized = matches!(canonical, "List" | "Map" | "Set" | "Fn" | "Ref");
        if !parameterized {
          return Ok(());
        }
        return Err(format!(
          "Bare `{canonical}` leaves its nested type dynamic. Use an explicit type such as `{}`; write `Dynamic` as a nested type only when the boundary is intentionally dynamic.",
          parameterized_type_example(canonical)
        ));
      }
      if is_qualified_nominal_schema_ref(s) {
        check_no_excess_quotes(schema)?;
        let schema_edn = schema_cirru_to_edn(schema.clone());
        let annotation = CalcitTypeAnnotation::parse_type_annotation_from_edn(&schema_edn);
        if matches!(
          annotation.as_ref(),
          CalcitTypeAnnotation::TypeRef(name, args)
            if name.as_ref() == s.trim_start_matches('\'') && args.is_empty()
        ) {
          return Ok(());
        }
        return Err(format!("Failed to parse fully qualified nominal value schema `{s}`"));
      }
      if PARAMETERIZED_SCHEMA_TAGS.contains(&tag_name) {
        let example = CalcitTypeAnnotation::canonical_type_symbol_name(tag_name).map_or("List Bool", parameterized_type_example);
        return Err(format!(
          "Bare `:{tag_name}` leaves its nested type dynamic. Use an explicit type such as `{example}`; write `Dynamic` as a nested type only when the boundary is intentionally dynamic."
        ));
      }
      if PRIMITIVE_SCHEMA_TAGS.contains(&tag_name) {
        return Ok(());
      }
      // A bare nominal name (`Point`) resolves in the definition's namespace
      // like nested ones do: a local definition, a `:refer` import, then
      // `calcit.core` (#2677). Only the spelling is checked here. Core
      // generics such as `Option` need their type arguments.
      if let Some(expected_args) = core_nominal_schema_short_ref_arity(s) {
        let name = s.trim_start_matches('\'');
        return Err(format!(
          "Core nominal type `{name}` expects {expected_args} type argument{}, got 0. Write it applied, such as `{}`.",
          if expected_args == 1 { "" } else { "s" },
          if expected_args == 1 {
            "Option Number"
          } else {
            "Result Number String"
          }
        ));
      }
      if is_bare_nominal_schema_name(s) {
        return Ok(());
      }
      return Err(format!(
        "Unknown value schema `{s}`. Use a type name such as `String`, a nominal type such as `Store` (defined in this namespace or brought in with `:refer`), `schema/Store` (an `:as` alias) or `app.schema/Store`, a type application such as `Ref Bool`, or a function type such as `Fn (-> Unit)`; a Snapshot stores them as `quote String` or `quote $ Fn (-> Unit)`."
      ));
    }
  };

  let is_macro_schema = matches!(raw_items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "::")
    && raw_items.get(1).and_then(canonical_schema_symbol_from_cirru) == Some("Macro");
  let items: &[Cirru] = if matches!(raw_items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "::") {
    let is_function_schema = raw_items
      .get(1)
      .and_then(canonical_schema_symbol_from_cirru)
      .is_some_and(|name| matches!(name, "Fn" | "Macro"));
    if !is_function_schema {
      return validate_standalone_type_schema_inner(schema, allow_legacy_nil);
    }
    if raw_items.len() != 3 {
      return Err(
        "Retired wrapped schema `:: 'Fn $ {} …` expects exactly 3 items; write the compact `Fn Number (-> String)` instead".to_owned(),
      );
    }
    match (&raw_items[1], &raw_items[2]) {
      (tag, Cirru::List(inner_items)) if canonical_schema_symbol_from_cirru(tag).is_some_and(|name| matches!(name, "Fn" | "Macro")) => {
        inner_items
      }
      (Cirru::Leaf(tag), _) => {
        return Err(format!(
          "Wrapped schema type must be `Fn` or `Macro`, got: `{tag}`. Write the compact form such as `Fn String (-> Bool)`"
        ));
      }
      _ => {
        return Err(
          "Retired wrapped schema expects `Fn` or `Macro` followed by a `{}` map; write the compact form such as `Fn String (-> Bool)`"
            .to_owned(),
        );
      }
    }
  } else if matches!(raw_items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "{}") {
    return Err(
      "Legacy unwrapped callable schema maps are not accepted by `calcit edit schema`. Write a function type such as `Fn String (-> Bool)`, or a macro contract such as `Macro (Expr Dynamic) (-> (Expr Dynamic))`."
        .to_owned(),
    );
  } else {
    return validate_standalone_type_schema_inner(schema, allow_legacy_nil);
  };

  for pair in items.iter().skip(1) {
    if matches!(pair, Cirru::List(xs) if matches!(xs.first(), Some(Cirru::Leaf(key)) if key.as_ref() == ":kind")) {
      return Err(
        "Wrapped callable schemas must not repeat `:kind`. Write the compact `Fn …` or `Macro …` form, which carries the kind in its head."
          .to_owned(),
      );
    }
  }

  let Some(Cirru::Leaf(head)) = items.first() else {
    return Err("Schema must be a non-empty list starting with `{}`".to_owned());
  };

  if head.as_ref() != "{}" {
    return Err(format!(
      "Schema must be a type such as `String`, `List Number` or `Fn String (-> Bool)`, got a list headed by `{head}`."
    ));
  }

  // Reject deprecated :nil type annotation
  if !allow_legacy_nil {
    check_no_nil_type(schema)?;
  }

  // Reject excess-quoted type variables like ''T.
  check_no_excess_quotes(schema)?;

  // Field-level validation
  for pair in items.iter().skip(1) {
    let Cirru::List(xs) = pair else {
      let text = cirru_parser::format(std::slice::from_ref(pair), true.into()).unwrap_or_else(|_| format!("{pair:?}"));
      return Err(format!("Each schema field must be a `(:key val)` pair list, got: {text}"));
    };

    if xs.len() < 2 {
      return Err(format!(
        "Schema field pair must have exactly 2 elements, got {} in: {xs:?}",
        xs.len()
      ));
    }

    let Some(Cirru::Leaf(key)) = xs.first() else {
      return Err(format!("Schema field key must be a leaf tag, got: {:?}", xs.first()));
    };

    if !VALID_SCHEMA_FIELDS.contains(&key.as_ref()) {
      return Err(format!(
        "Unknown schema field: `{key}`. Valid fields: {}",
        VALID_SCHEMA_FIELDS.join(", ")
      ));
    }
  }

  // --- Type-variable consistency check ---
  // Collect declared generics, args, and return from the schema pairs.
  let mut generics_node: Option<&Cirru> = None;
  let mut args_node: Option<&Cirru> = None;
  let mut return_node: Option<&Cirru> = None;
  let mut rest_node: Option<&Cirru> = None;
  let mut required_node: Option<&Cirru> = None;
  let mut optional_node: Option<&Cirru> = None;
  let mut expansion_node: Option<&Cirru> = None;
  let mut capabilities_node: Option<&Cirru> = None;
  let mut legacy_origin_node: Option<&Cirru> = None;
  let mut where_node: Option<&Cirru> = None;
  let mut features_node: Option<&Cirru> = None;
  let mut async_node: Option<&Cirru> = None;
  let mut open_node: Option<&Cirru> = None;
  let mut guard_node: Option<&Cirru> = None;
  let mut cases_node: Option<&Cirru> = None;

  for pair in items.iter().skip(1) {
    if let Cirru::List(xs) = pair
      && let (Some(Cirru::Leaf(key)), Some(val)) = (xs.first(), xs.get(1))
    {
      match key.as_ref() {
        ":generics" => generics_node = Some(val),
        ":args" => args_node = Some(val),
        ":return" => return_node = Some(val),
        ":required" => required_node = Some(val),
        ":optional" => optional_node = Some(val),
        ":expansion" => expansion_node = Some(val),
        ":capabilities" => capabilities_node = Some(val),
        ":legacy-origin" => legacy_origin_node = Some(val),
        ":rest" => rest_node = Some(val),
        ":where" => where_node = Some(val),
        ":features" => features_node = Some(val),
        ":async" => async_node = Some(val),
        ":guard" => {
          if guard_node.is_some() || xs.len() != 2 {
            return Err("`:guard` requires exactly one target type in a `Fn` schema".to_owned());
          }
          guard_node = Some(val);
        }
        ":cases" => {
          if cases_node.is_some() || xs.len() != 2 {
            return Err("`:cases` may appear at most once in a `Fn` schema".to_owned());
          }
          cases_node = Some(val);
        }
        ":open" => {
          if open_node.is_some() {
            return Err("`:open` may appear at most once in a `Fn` schema".to_owned());
          }
          open_node = Some(val)
        }
        _ => {}
      }
    }
  }

  if let Some(gen_node) = generics_node {
    let declared: HashSet<String> = parse_generics_vars(gen_node);

    // Collect used type vars from :args, :return, :rest
    let mut used: HashSet<String> = HashSet::new();
    if let Some(node) = args_node {
      collect_type_vars(node, &mut used);
    }
    if let Some(node) = return_node {
      collect_type_vars(node, &mut used);
    }
    if let Some(node) = rest_node {
      collect_type_vars(node, &mut used);
    }
    for node in [required_node, optional_node, expansion_node].into_iter().flatten() {
      collect_type_vars(node, &mut used);
    }
    if let Some(node) = where_node {
      collect_type_vars(node, &mut used);
    }

    // Every declared var must be used at least once
    for var in &declared {
      if !used.contains(var) {
        return Err(format!(
          "Generic type variable `'{var}` is declared in `:generics` but never used in `:args`, `:rest`, or `:return`."
        ));
      }
    }

    // Every used var must be declared in :generics
    for var in &used {
      if !declared.contains(var) && looks_like_undeclared_type_var(var) {
        return Err(format!(
          "Type variable `'{var}` is used in `:args`/`:rest`/`:return` but not declared in `:generics`."
        ));
      }
    }
  } else {
    // No :generics — any type var usage is an error
    let mut used: HashSet<String> = HashSet::new();
    if let Some(node) = args_node {
      collect_type_vars(node, &mut used);
    }
    if let Some(node) = return_node {
      collect_type_vars(node, &mut used);
    }
    if let Some(node) = rest_node {
      collect_type_vars(node, &mut used);
    }
    for node in [required_node, optional_node, expansion_node].into_iter().flatten() {
      collect_type_vars(node, &mut used);
    }
    if let Some(node) = where_node {
      collect_type_vars(node, &mut used);
    }
    if let Some(var) = used.iter().find(|name| looks_like_undeclared_type_var(name)) {
      return Err(format!("Type variable `'{var}` is used but no `:generics` field is declared."));
    }
  }

  if let Some(capabilities_val) = capabilities_node {
    let Cirru::List(items) = capabilities_val else {
      return Err("`:capabilities` must be a hashset like `(#{} :platform-read :log)`".to_owned());
    };
    if !matches!(items.first(), Some(Cirru::Leaf(first)) if first.as_ref() == "#{}") {
      return Err("`:capabilities` must be a hashset like `(#{} :platform-read :log)`".to_owned());
    }
    for item in items.iter().skip(1) {
      let Cirru::Leaf(name) = item else {
        return Err("`:capabilities` hashset items must be simple leaf tags".to_owned());
      };
      if !name.starts_with(':') {
        return Err(format!("Macro capability `{name}` must be a colon-prefixed tag"));
      }
      let Some(cap) = crate::calcit::MacroCapability::parse(name) else {
        return Err(format!(
          "Unknown macro capability `{name}`. Allowed compile-time macro capabilities are `:platform-read` and `:log`"
        ));
      };
      if !allow_legacy_nil && !cap.is_allowed() {
        let hint = if cap == crate::calcit::MacroCapability::FsRead {
          "use compile-time `include-text` or `include-bytes` instead of `:fs-read`"
        } else {
          "macros must remain deterministic AST rewriters; only `:platform-read` and `:log` may be declared"
        };
        return Err(format!(
          "Macro capability `:{}` is not allowed on `Macro` schemas ({hint})",
          cap.as_str()
        ));
      }
    }
  }

  if let Some(legacy_origin) = legacy_origin_node
    && !matches!(legacy_origin, Cirru::Leaf(value) if matches!(value.as_ref(), ":fn" | ":dynamic"))
  {
    return Err("`:legacy-origin` must be `:fn` or `:dynamic`".to_owned());
  }

  if guard_node.is_some() && is_macro_schema {
    return Err("`:guard` is only allowed on `Fn` schemas".to_owned());
  }

  if let Some(cases_val) = cases_node {
    if is_macro_schema {
      return Err("`:cases` is only allowed on `Fn` schemas".to_owned());
    }
    let Cirru::List(case_items) = cases_val else {
      return Err("`:cases` must be a list of `Fn` schemas".to_owned());
    };
    let start = usize::from(matches!(case_items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "[]"));
    if case_items.len() <= start {
      return Err("`:cases` needs at least one `Fn` signature".to_owned());
    }
    for case_node in &case_items[start..] {
      validate_schema_for_write_inner(case_node, allow_legacy_nil)?;
    }
  }

  if open_node.is_some() && is_macro_schema {
    return Err("`:open` is only allowed on `Fn` schemas, not on `Macro` contracts".to_owned());
  }

  if let Some(open) = open_node {
    if matches!(open, Cirru::Leaf(value) if value.as_ref() == ":cache") {
      return Err(crate::calcit::type_expr::removed_open_cache_fn_message());
    }
    if !matches!(open, Cirru::Leaf(value) if value.starts_with(':') && crate::calcit::FnOpenReason::parse(value).is_some()) {
      return Err("`:open` must be `:reflect`, `:decode` or `:host` (`:intrinsic` is reserved for calcit.core)".to_owned());
    }
  }

  if let Some(async_value) = async_node
    && !matches!(async_value, Cirru::Leaf(value) if matches!(value.as_ref(), "true" | "false"))
  {
    return Err("`:async` must be `true` or `false`".to_owned());
  }

  // Validate :features value — must be a hashset of tags
  if let Some(features_val) = features_node {
    match features_val {
      Cirru::List(items) => {
        // Check it's a hashset: `(#{} tag1 tag2 ...)`
        let Some(Cirru::Leaf(first)) = items.first() else {
          return Err("`:features` must be a hashset like `(#{} :tag1 :tag2)`".to_owned());
        };
        if first.as_ref() != "#{}" {
          return Err("`:features` must be a hashset like `(#{} :tag1 :tag2)`".to_owned());
        }
        for item in items.iter().skip(1) {
          if !matches!(item, Cirru::Leaf(_)) {
            return Err("`:features` hashset items must be simple leaf tags".to_owned());
          }
        }
      }
      _ => {
        return Err("`:features` must be a hashset like `(#{} :tag1 :tag2)`".to_owned());
      }
    }
  }

  // Run the general EDN parser after field-specific checks so malformed
  // capability metadata receives the stable schema diagnostic above.
  parse_schema_data(schema)?;

  Ok(())
}

impl From<CodeEntry> for Edn {
  fn from(data: CodeEntry) -> Self {
    Edn::struct_from_pairs("CodeEntry", &code_entry_edn_pairs(&data))
  }
}

/// Reject schema input written in the canonical `:: 'Fn $ {} …` form when a
/// compact `quote $ Fn …` spelling exists, pointing at that spelling.
pub fn reject_legacy_schema_input(schema: &Cirru) -> Result<(), String> {
  if crate::calcit::type_expr::is_compact_payload(schema) {
    return Ok(());
  }
  let Cirru::List(items) = schema else { return Ok(()) };
  if !matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "::" | "{}")) {
    return Ok(());
  }
  let Ok(annotation) = parse_schema_annotation_for_write(schema) else {
    return Ok(());
  };
  let suggestion = match schema_annotation_to_storage_edn(annotation.as_ref()) {
    Edn::Quote(Cirru::Leaf(name)) => format!("quote {name}"),
    Edn::Quote(compact) => format!("quote $ {}", render_cirru_inline(&compact)),
    _ => return Ok(()),
  };
  Err(format!(
    "[{LEGACY_TYPE_SYNTAX_CODE}] the `::`/`{{}}` schema syntax `{}` is retired; write `{suggestion}` instead.",
    render_cirru_inline(schema)
  ))
}

/// Validate and parse one schema submitted through `calcit edit schema`.
/// Leaf schemas cannot be round-tripped through `parse_schema_data`, whose
/// Cirru formatter requires a top-level expression, so they are converted
/// directly into EDN before type parsing.
pub fn parse_schema_annotation_for_write(schema: &Cirru) -> Result<Arc<CalcitTypeAnnotation>, String> {
  parse_schema_annotation_for_write_inner(schema, false)
}

/// Parse an existing Snapshot schema while allowing untouched retired capability tags
/// so source-editing tools can open and migrate the Snapshot and `--check-only` reports `E_MACRO_CAPABILITY`.
pub(super) fn parse_schema_annotation_for_load(schema: &Cirru) -> Result<Arc<CalcitTypeAnnotation>, String> {
  parse_schema_annotation_for_write_inner(schema, true)
}

fn parse_schema_annotation_for_write_inner(schema: &Cirru, allow_legacy_nil: bool) -> Result<Arc<CalcitTypeAnnotation>, String> {
  // Compact `Fn Number (-> String)` input is surface syntax; storage keeps the canonical form.
  if crate::calcit::type_expr::is_compact_payload(schema) {
    let canonical = crate::calcit::type_expr::desugar_type_expr(schema).map_err(|e| format!("invalid compact type expression: {e}"))?;
    return parse_schema_annotation_for_write_inner(&canonical, allow_legacy_nil);
  }
  // A bare compact name such as `app.main/Person` (from `quote app.main/Person`).
  if let Cirru::Leaf(name) = schema
    && !name.starts_with(['\'', ':', '|'])
    && let Ok(quoted @ Cirru::Leaf(_)) = crate::calcit::type_expr::desugar_type_expr(schema)
    && quoted != *schema
  {
    return parse_schema_annotation_for_write_inner(&quoted, allow_legacy_nil);
  }
  validate_schema_for_write_inner(schema, allow_legacy_nil)?;
  if !matches!(schema, Cirru::Leaf(_)) {
    parse_schema_data(schema)?;
  }
  let schema_edn = schema_cirru_to_edn(schema.clone());
  if let Some(annotation) = parse_zero_payload_schema_wrapper(&schema_edn) {
    return Ok(annotation);
  }
  if let Some(signature) = CalcitTypeAnnotation::parse_macro_signature_from_edn(&schema_edn) {
    return Ok(Arc::new(CalcitTypeAnnotation::Macro(Arc::new(signature))));
  }
  if declares_strict_macro_contract(&schema_edn) {
    return Err(
      "invalid strict `Macro` contract: :required/:optional/:rest must list syntax contracts such as 'Syntax or 'Expr, :expansion must be a contract such as `:: 'Expr 'Dynamic`, and :capabilities must be a set of known capability tags"
        .to_owned(),
    );
  }
  if let Some(signature) = CalcitTypeAnnotation::parse_fn_schema_from_edn(&schema_edn) {
    if matches!(signature.fn_kind, SchemaKind::Macro) {
      return Err(
        "legacy `:kind :macro` function schemas are no longer writable; declare a strict `Macro` contract with :required/:optional/:rest, :expansion, and :capabilities instead"
          .to_owned(),
      );
    }
    return Ok(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature))));
  }
  Ok(CalcitTypeAnnotation::parse_type_annotation_from_edn(&schema_edn))
}

/// A `Macro` wrapper (or `:kind :macro` map) that carries strict contract keys
/// is a strict macro declaration; when it fails strict parsing it must not fall
/// through to an ordinary type, because the loader would then reject the entry.
pub(super) fn declares_strict_macro_contract(schema: &Edn) -> bool {
  let map = match schema {
    Edn::Enum(view) if matches!(view.variant.as_ref(), "macro" | "Macro") => match view.extra.first() {
      Some(Edn::Map(map)) => map,
      _ => return true,
    },
    Edn::Map(map) if matches!(map.tag_get("kind"), Some(Edn::Tag(tag)) if tag.ref_str() == "macro") => map,
    _ => return false,
  };
  ["required", "optional", "rest", "expansion", "capabilities"]
    .iter()
    .any(|key| map.tag_get(key).is_some())
}

impl From<&CodeEntry> for Edn {
  fn from(data: &CodeEntry) -> Self {
    Edn::struct_from_pairs("CodeEntry", &code_entry_edn_pairs(data))
  }
}

impl CodeEntry {
  pub fn from_code(code: Cirru) -> Self {
    CodeEntry {
      doc: "".to_owned(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code,
      schema: DYNAMIC_TYPE.clone(),
      ffi: None,
    }
  }
}

pub(super) fn code_declares_macro(code: &Cirru) -> bool {
  matches!(code, Cirru::List(items) if matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "defmacro"))
}

/// Build the narrowest safe macro contract recoverable from source syntax.
/// Parameter shape is structural evidence, while semantic input categories and
/// expansion types are not, so callers get Syntax inputs, an `Expr<Dynamic>`
/// expansion, and no compile-time capabilities. Projects can refine that
/// conservative contract after the Snapshot becomes readable.
pub fn conservative_macro_schema(code: &Cirru, owner: &str) -> Result<Option<Arc<CalcitTypeAnnotation>>, String> {
  if !code_declares_macro(code) {
    return Ok(None);
  }
  let Cirru::List(items) = code else {
    unreachable!("code_declares_macro only accepts list forms")
  };
  let Some(Cirru::List(params)) = items.get(2) else {
    return Err(format!(
      "{owner}: cannot derive a strict `defmacro` schema: expected a parameter list"
    ));
  };
  let shape = ParamShape::from_tokens(params.iter().filter_map(|item| match item {
    Cirru::Leaf(token) if matches!(token.as_ref(), "[]" | ",") => None,
    Cirru::Leaf(token) if token.as_ref() == "?" => Some(ParamShapeToken::LegacyOptionalMark),
    Cirru::Leaf(token) if token.as_ref() == "&" => Some(ParamShapeToken::RestMark),
    _ => Some(ParamShapeToken::Binding),
  }));
  if !shape.errors.is_empty() {
    return Err(format!(
      "{owner}: cannot derive a strict `defmacro` schema: malformed parameter list: {}",
      shape.errors.join("; ")
    ));
  }
  Ok(Some(Arc::new(CalcitTypeAnnotation::Macro(Arc::new(MacroSignature {
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    required_inputs: Arc::new(vec![MacroSyntaxType::Syntax; shape.required]),
    optional_inputs: Arc::new(vec![MacroSyntaxType::Syntax; shape.optional]),
    rest_input: shape.has_rest.then_some(MacroSyntaxType::Syntax),
    expansion: MacroExpansionType::Expr(DYNAMIC_TYPE.clone()),
    capabilities: Arc::new(HashSet::new()),
    features: Arc::new(HashSet::new()),
  })))))
}

pub(super) fn normalize_schema_for_code(code: &Cirru, schema: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  // Data declarations are definition values, not untyped application data.
  // Older snapshots stored their root schema as Dynamic because the concrete
  // fields/variants/methods live in the source form. Keep that compatibility
  // on load, but immediately canonicalize it to the existing definition-kind
  // markers so Dynamic metrics only describe genuinely unknown slots.
  if matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic)
    && let Cirru::List(items) = code
    && let Some(Cirru::Leaf(head)) = items.first()
  {
    let marker = match head.as_ref() {
      "defstruct" => Some(crate::calcit::OpenTypeFamily::StructDef),
      "defenum" => Some(crate::calcit::OpenTypeFamily::EnumDef),
      "defunion" | "defexternal-union" => Some(crate::calcit::OpenTypeFamily::UnionDef),
      "deftrait" | "defexternal" => Some(crate::calcit::OpenTypeFamily::TraitDef),
      "defimpl" => Some(crate::calcit::OpenTypeFamily::ImplDef),
      _ => None,
    };
    if let Some(marker) = marker {
      return Arc::new(CalcitTypeAnnotation::OpenFamily(marker));
    }
  }

  schema.clone()
}
