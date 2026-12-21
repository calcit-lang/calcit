use super::*;

fn edn_map_get_field<'a>(map: &'a EdnMapView, key: &str) -> &'a Edn {
  map.get(&Edn::tag(key)).or_else(|| map.get(&Edn::str(key))).unwrap_or(&Edn::Nil)
}

pub(super) fn load_snapshot_data_inner(
  data: &Edn,
  path: &str,
  strict_macros: bool,
  reject_forbidden_nil_types: bool,
) -> Result<Snapshot, String> {
  check_removed_0_37_spellings(data, path)?;
  let Edn::Map(map) = data else {
    return Err(format!("expected snapshot root map, got {}", format_edn_preview(data)));
  };
  if map.contains_key("configs") {
    return Err(retired_snapshot_configs_error(path));
  }
  let pkg: Arc<str> = match edn_map_get_field(map, "package") {
    Edn::Str(s) => s.clone(),
    other => other.to_owned().try_into()?,
  };
  let files_edn = edn_map_get_field(map, "files");
  legacy_optional_type_error(&collect_raw_legacy_optional_hits(files_edn), path)?;
  legacy_any_type_error(&collect_raw_legacy_any_hits(files_edn), path)?;
  if reject_forbidden_nil_types {
    forbidden_nil_type_error(&collect_raw_forbidden_nil_type_hits(files_edn), path)?;
  }
  check_raw_schema_syntax(files_edn, path)?;
  let mut files: HashMap<String, FileInSnapShot> = parse_files_with_context(files_edn)?;
  check_snapshot_code_type_syntax(&files, path, reject_forbidden_nil_types)?;
  if strict_macros {
    validate_strict_macro_schemas(&files, path)?;
  }
  let about = match edn_map_get_field(map, "about") {
    Edn::Nil => None,
    Edn::Str(s) => Some(s.to_string()),
    value => {
      let s: Arc<str> = value.to_owned().try_into()?;
      Some(s.to_string())
    }
  };
  let meta_ns = format!("{pkg}.$meta");
  files.insert(meta_ns.to_owned(), gen_meta_ns(&meta_ns, path));
  let entries = parse_entries_with_context(edn_map_get_field(map, "entries"), true)?;
  let targets = parse_module_targets(edn_map_get_field(map, "targets"))?;
  let verification = parse_verification(edn_map_get_field(map, "verification"), &entries)?;
  let version = match map.get(&Edn::tag("version")) {
    Some(_) => parse_snapshot_config_string_field(map, "version", "snapshot")?,
    None => default_version(),
  };

  if !entries.contains_key(DEFAULT_ENTRY_NAME) {
    return Err("Snapshot `:entries` must contain a `:default` entry".to_owned());
  }

  let s = Snapshot {
    package: pkg.to_string(),
    about,
    version,
    targets,
    entries,
    verification,
    files,
    active_entry: default_active_entry(),
  };
  Ok(s)
}

pub(super) fn validate_strict_macro_schemas(files: &HashMap<String, FileInSnapShot>, path: &str) -> Result<(), String> {
  let mut namespaces = files.keys().collect::<Vec<_>>();
  namespaces.sort_unstable();
  for ns in namespaces {
    let file = &files[ns];
    let mut definitions = file.defs.keys().collect::<Vec<_>>();
    definitions.sort_unstable();
    for def_name in definitions {
      validate_strict_macro_schema(&file.defs[def_name], ns, def_name, path)?;
    }
  }
  Ok(())
}

pub(super) fn validate_strict_macro_schema(entry: &CodeEntry, ns: &str, def_name: &str, path: &str) -> Result<(), String> {
  if !code_declares_macro(&entry.code) || matches!(entry.schema.as_ref(), CalcitTypeAnnotation::Macro(_)) {
    return Ok(());
  }
  let found = match entry.schema.as_ref() {
    CalcitTypeAnnotation::Fn(_) => "a runtime Fn schema",
    CalcitTypeAnnotation::Dynamic => "a Dynamic schema",
    _ => "a non-Macro schema",
  };
  Err(format!(
    "legacy macro schema at snapshot.files[{ns:?}].defs[{def_name:?}].schema: `defmacro` requires a strict `Macro` contract with :required/:optional/:rest, :expansion, and :capabilities, but found {found}. Migrate this definition with the final compatible Calcit 0.13.51 release, then retry `calcit '{path}' --check-only`."
  ))
}

/// Expand a `defexternal` authoring shorthand into the canonical `deftrait` code
/// plus external-object `:ffi` metadata. This keeps preprocess/type/codegen/query
/// unchanged: `defexternal` is only a declaration surface.
pub(super) fn normalize_defexternal_code(code: Cirru, owner: &str) -> Result<(Cirru, Edn), String> {
  let Cirru::List(items) = &code else {
    return Err(format!("{owner}: expected `defexternal` form to be a list"));
  };
  if items.len() < 2 {
    return Err(format!("{owner}: `defexternal` requires a trait name and members"));
  }
  let name = match items.get(1) {
    Some(Cirru::Leaf(name)) if !name.is_empty() => name.clone(),
    other => {
      return Err(format!(
        "{owner}: `defexternal` expects a trait name symbol, got {}",
        format_cirru_preview(other)
      ));
    }
  };

  let mut target: Option<Edn> = None;
  let mut names_pairs: Vec<(Edn, Edn)> = vec![];
  let mut writable: Vec<Edn> = vec![];
  let mut members: Vec<Cirru> = vec![];

  for item in &items[2..] {
    let Cirru::List(parts) = item else {
      return Err(format!(
        "{owner}: `defexternal` expects option/member entries, got {}",
        format_cirru_preview(Some(item))
      ));
    };
    let Some(Cirru::Leaf(head)) = parts.first() else {
      return Err(format!(
        "{owner}: `defexternal` expects option/member heads, got {}",
        format_cirru_preview(Some(item))
      ));
    };
    // Each outer option or member is a head plus exactly one value. Plural
    // contents stay inside that single value (`:names` map / `:writable` set).
    if parts.len() != 2 {
      return Err(format!(
        "{owner}: `defexternal` entry `{head}` expects exactly one value, got {} part(s)",
        parts.len()
      ));
    }
    match head.as_ref() {
      ":target" => {
        if target.is_some() {
          return Err(format!("{owner}: `defexternal` declares `:target` more than once"));
        }
        let value = parts
          .get(1)
          .ok_or_else(|| format!("{owner}: `defexternal` `:target` is missing a value"))?;
        target = Some(parse_defexternal_target(value, owner)?);
      }
      ":names" => {
        let value = parts
          .get(1)
          .ok_or_else(|| format!("{owner}: `defexternal` `:names` is missing a map"))?;
        names_pairs.extend(parse_defexternal_names(value, owner)?);
      }
      ":writable" => {
        let value = parts
          .get(1)
          .ok_or_else(|| format!("{owner}: `defexternal` `:writable` is missing a set"))?;
        writable.extend(parse_defexternal_writable(value, owner)?);
      }
      "requires" | "'requires" => {
        members.push(Cirru::List(vec![parts[0].clone(), parts[1].clone()]));
      }
      ":backend" | ":kind" => {
        return Err(format!(
          "{owner}: `defexternal` does not accept `{head}`; it always produces `:backend :js` and `:kind :external-object`"
        ));
      }
      _ if head.starts_with(':') || head.starts_with('.') => {
        let value = parts
          .get(1)
          .ok_or_else(|| format!("{owner}: `defexternal` member `{head}` is missing a schema/value"))?;
        members.push(Cirru::List(vec![parts[0].clone(), value.clone()]));
      }
      other => {
        return Err(format!(
          "{owner}: `defexternal` expects field (`:field Type`) or method (`.method Schema`) members, got `{other}`"
        ));
      }
    }
  }

  if members.is_empty() {
    return Err(format!("{owner}: `defexternal` requires at least one field or method member"));
  }

  let mut trait_items: Vec<Cirru> = vec![Cirru::Leaf(Arc::from("deftrait")), Cirru::Leaf(name)];
  trait_items.extend(members.iter().cloned());
  let trait_code = Cirru::List(trait_items);

  let mut ffi_pairs: Vec<(Edn, Edn)> = vec![
    (Edn::tag("backend"), Edn::tag("js")),
    (Edn::tag("kind"), Edn::tag("external-object")),
  ];
  if let Some(target) = target {
    ffi_pairs.push((Edn::tag("target"), target));
  }
  if !names_pairs.is_empty() {
    ffi_pairs.push((Edn::tag("names"), Edn::Map(EdnMapView(HashMap::from_iter(names_pairs)))));
  }
  if !writable.is_empty() {
    #[allow(clippy::mutable_key_type)]
    let set: HashSet<Edn> = writable.into_iter().collect();
    ffi_pairs.push((Edn::tag("writable"), Edn::Set(EdnSetView(set))));
  }

  Ok((trait_code, Edn::Map(EdnMapView(HashMap::from_iter(ffi_pairs)))))
}

/// Parse a `defexternal` `:target` value into a canonical target tag.
pub(super) fn parse_defexternal_target(value: &Cirru, owner: &str) -> Result<Edn, String> {
  let Cirru::Leaf(value) = value else {
    return Err(format!(
      "{owner}: `defexternal` `:target` expects a tag, got {}",
      format_cirru_preview(Some(value))
    ));
  };
  let name = value.trim_start_matches(':');
  match name {
    "browser" | "node" | "native" | "wasm" => Ok(Edn::tag(name)),
    _ => Err(format!(
      "{owner}: unknown `defexternal` `:target` `{name}`; expected browser, node, native, or wasm"
    )),
  }
}

/// Parse a `defexternal` `:names` map into Calcit-name/host-name tag/string pairs.
pub(super) fn parse_defexternal_names(value: &Cirru, owner: &str) -> Result<Vec<(Edn, Edn)>, String> {
  let Cirru::List(items) = value else {
    return Err(format!(
      "{owner}: `defexternal` `:names` expects a map, got {}",
      format_cirru_preview(Some(value))
    ));
  };
  let Some(Cirru::Leaf(head)) = items.first() else {
    return Err(format!("{owner}: `defexternal` `:names` expects a `{{}}` map head"));
  };
  if head.as_ref() != "{}" {
    return Err(format!("{owner}: `defexternal` `:names` expects a map, got `{head}`"));
  }
  let pairs = &items[1..];
  let mut result = vec![];
  for pair in pairs {
    let Cirru::List(pair) = pair else {
      return Err(format!(
        "{owner}: `defexternal` `:names` expects `(key value)` pairs, got {}",
        format_cirru_preview(Some(pair))
      ));
    };
    if pair.len() != 2 {
      return Err(format!("{owner}: `defexternal` `:names` expects `(key value)` pairs"));
    }
    let key = match &pair[0] {
      Cirru::Leaf(key) if key.starts_with(':') => Edn::tag(key.trim_start_matches(':')),
      other => {
        return Err(format!(
          "{owner}: `defexternal` `:names` keys must be tags, got {}",
          format_cirru_preview(Some(other))
        ));
      }
    };
    let host = match &pair[1] {
      Cirru::Leaf(host) if host.starts_with('|') => Edn::str(host.trim_start_matches('|')),
      other => {
        return Err(format!(
          "{owner}: `defexternal` `:names` values must be strings, got {}",
          format_cirru_preview(Some(other))
        ));
      }
    };
    result.push((key, host));
  }
  Ok(result)
}

/// Parse a `defexternal` `:writable` set into field tags.
pub(super) fn parse_defexternal_writable(value: &Cirru, owner: &str) -> Result<Vec<Edn>, String> {
  let Cirru::List(items) = value else {
    return Err(format!(
      "{owner}: `defexternal` `:writable` expects a set, got {}",
      format_cirru_preview(Some(value))
    ));
  };
  let Some(Cirru::Leaf(head)) = items.first() else {
    return Err(format!("{owner}: `defexternal` `:writable` expects a `#{{}}` set head"));
  };
  if head.as_ref() != "#{}" {
    return Err(format!("{owner}: `defexternal` `:writable` expects a set, got `{head}`"));
  }
  let mut result = vec![];
  for item in &items[1..] {
    match item {
      Cirru::Leaf(field) if field.starts_with(':') => result.push(Edn::tag(field.trim_start_matches(':'))),
      other => {
        return Err(format!(
          "{owner}: `defexternal` `:writable` entries must be field tags, got {}",
          format_cirru_preview(Some(other))
        ));
      }
    }
  }
  Ok(result)
}

/// Render a Cirru node for diagnostics, or `<missing>` when absent.
pub(super) fn format_cirru_preview(node: Option<&Cirru>) -> String {
  match node {
    Some(node) => format!("{node:?}"),
    None => "<missing>".to_owned(),
  }
}

/// Whether a definition body uses the `defexternal` shorthand head.
pub fn code_declares_defexternal(code: &Cirru) -> bool {
  matches!(code, Cirru::List(items) if matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "defexternal"))
}

/// Whether a definition body uses the `defexternal-union` shorthand head.
pub fn code_declares_defexternal_union(code: &Cirru) -> bool {
  matches!(code, Cirru::List(items) if matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "defexternal-union"))
}

/// Parse a `defexternal-union` `:target` value into a canonical JS target tag (`:browser` or `:node`).
pub(super) fn parse_defexternal_union_target(value: &Cirru, owner: &str) -> Result<Edn, String> {
  let Cirru::Leaf(value) = value else {
    return Err(format!(
      "{owner}: `defexternal-union` `:target` expects a tag, got {}",
      format_cirru_preview(Some(value))
    ));
  };
  let name = value.trim_start_matches(':');
  match name {
    "browser" | "node" => Ok(Edn::tag(name)),
    _ => Err(format!(
      "{owner}: `defexternal-union` `:target` only supports `:browser` or `:node`, got `{name}`"
    )),
  }
}

/// Expand a `defexternal-union` authoring shorthand into canonical `defunion` code
/// plus external-union `:ffi` metadata (`:backend :js`, `:kind :external-union`,
/// optional `:target :browser`/`:node`).
pub(super) fn normalize_defexternal_union_code(code: Cirru, owner: &str) -> Result<(Cirru, Edn), String> {
  let Cirru::List(items) = &code else {
    return Err(format!("{owner}: expected `defexternal-union` form to be a list"));
  };
  if items.len() < 2 {
    return Err(format!("{owner}: `defexternal-union` requires a union name and member types"));
  }
  let name = match items.get(1) {
    Some(Cirru::Leaf(name)) if !name.is_empty() => name.clone(),
    other => {
      return Err(format!(
        "{owner}: `defexternal-union` expects a union name symbol, got {}",
        format_cirru_preview(other)
      ));
    }
  };

  let mut target: Option<Edn> = None;
  let mut members: Vec<Cirru> = vec![];

  let push_member_leaf = |leaf: &Arc<str>, members: &mut Vec<Cirru>| -> Result<(), String> {
    let text = leaf.as_ref();
    if text.is_empty() || text.starts_with([':', '|', '"', '\'']) {
      return Err(format!(
        "{owner}: `defexternal-union` members must be named `defexternal` host traits or nested `defexternal-union` types, got `{text}`"
      ));
    }
    members.push(Cirru::Leaf(leaf.clone()));
    Ok(())
  };

  for item in &items[2..] {
    match item {
      Cirru::Leaf(leaf) => {
        push_member_leaf(leaf, &mut members)?;
      }
      Cirru::List(parts) => {
        let Some(first) = parts.first() else {
          return Err(format!("{owner}: `defexternal-union` cannot contain an empty member list"));
        };
        if let Cirru::Leaf(head) = first
          && head.starts_with(':')
        {
          match head.as_ref() {
            ":target" => {
              if parts.len() != 2 {
                return Err(format!(
                  "{owner}: `defexternal-union` `:target` expects exactly one value, got {} part(s)",
                  parts.len()
                ));
              }
              if target.is_some() {
                return Err(format!("{owner}: `defexternal-union` declares `:target` more than once"));
              }
              target = Some(parse_defexternal_union_target(&parts[1], owner)?);
            }
            ":backend" | ":kind" => {
              return Err(format!(
                "{owner}: `defexternal-union` does not accept `{head}`; it always produces `:backend :js` and `:kind :external-union`"
              ));
            }
            other => {
              return Err(format!("{owner}: unknown `defexternal-union` option `{other}`"));
            }
          }
        } else {
          for member in parts {
            match member {
              Cirru::Leaf(leaf) => push_member_leaf(leaf, &mut members)?,
              other => {
                return Err(format!(
                  "{owner}: `defexternal-union` members must be named `defexternal` host traits or nested `defexternal-union` types, got {}",
                  format_cirru_preview(Some(other))
                ));
              }
            }
          }
        }
      }
    }
  }

  if members.len() < 2 {
    return Err(format!("{owner}: `defexternal-union` requires at least two member types"));
  }

  let mut union_items: Vec<Cirru> = vec![Cirru::Leaf(Arc::from("defunion")), Cirru::Leaf(name)];
  union_items.extend(members);
  let union_code = Cirru::List(union_items);

  let mut ffi_pairs: Vec<(Edn, Edn)> = vec![
    (Edn::tag("backend"), Edn::tag("js")),
    (Edn::tag("kind"), Edn::tag("external-union")),
  ];
  if let Some(target) = target {
    ffi_pairs.push((Edn::tag("target"), target));
  }

  Ok((union_code, Edn::Map(EdnMapView(HashMap::from_iter(ffi_pairs)))))
}

/// Apply the `defexternal` or `defexternal-union` shorthand, if present, to a parsed entry.
pub(super) fn normalize_entry_external(code: Cirru, ffi: Option<Edn>, owner: &str) -> Result<(Cirru, Option<Edn>), String> {
  if code_declares_defexternal(&code) {
    let (trait_code, generated_ffi) = normalize_defexternal_code(code, owner)?;
    if ffi.is_some() {
      return Err(format!(
        "{owner}: `defexternal` already declares external-object metadata; remove the explicit `:ffi` or use `deftrait` instead"
      ));
    }
    return Ok((trait_code, Some(generated_ffi)));
  }
  if code_declares_defexternal_union(&code) {
    let (union_code, generated_ffi) = normalize_defexternal_union_code(code, owner)?;
    if ffi.is_some() {
      return Err(format!(
        "{owner}: `defexternal-union` already declares external-union metadata; remove the explicit `:ffi` or use `defunion` instead"
      ));
    }
    return Ok((union_code, Some(generated_ffi)));
  }
  Ok((code, ffi))
}

/// Validate a `defexternal` or `defexternal-union` shorthand body before it is written to a Snapshot,
/// so malformed declarations fail at the edit boundary instead of at the next
/// load. Non-shorthand code is left untouched.
pub fn validate_defexternal_shorthand(code: &Cirru, owner: &str) -> Result<(), String> {
  if code_declares_defexternal(code) {
    normalize_defexternal_code(code.clone(), owner)?;
  } else if code_declares_defexternal_union(code) {
    normalize_defexternal_union_code(code.clone(), owner)?;
  }
  Ok(())
}

pub(super) fn parse_code_entry_with_context(data: &Edn, owner: &str) -> Result<CodeEntry, String> {
  with_type_annotation_warning_context(owner.to_owned(), || CodeEntry::try_from(data)).map_err(|e| format!("{owner}: {e}"))
}

pub(super) fn parse_file_in_snapshot_with_context(data: &Edn, file_name: &str) -> Result<FileInSnapShot, String> {
  match data {
    Edn::Map(map) => {
      let ns_value = map
        .get(&Edn::tag("ns"))
        .ok_or_else(|| format!("{file_name}: missing `:ns` field in FileEntry"))?;
      let defs_value = map
        .get(&Edn::tag("defs"))
        .ok_or_else(|| format!("{file_name}: missing `:defs` field in FileEntry"))?;

      let ns = NsEntry::try_from(ns_value).map_err(|e| format!("{file_name}/:ns: {e}"))?;
      let Edn::Map(defs_map) = defs_value else {
        return Err(format!(
          "{file_name}: failed to parse `:defs` as map: expected map; got {}",
          format_edn_preview(defs_value)
        ));
      };

      let mut defs = HashMap::with_capacity(defs_map.0.len());
      for (def_key, def_value) in defs_map.0.iter() {
        let def_name = parse_snapshot_identifier_key(def_key, &format!("{file_name}/:defs"))?;
        let owner = format!("{file_name}/{def_name}");
        let entry = parse_code_entry_with_context(def_value, &owner)?;
        insert_snapshot_identifier(&mut defs, def_name, entry, &format!("{file_name}/:defs"))?;
      }

      Ok(FileInSnapShot { ns, defs })
    }
    Edn::Struct(struct_value) => {
      let mut ns: Option<NsEntry> = None;
      let mut defs = HashMap::new();

      for (key, value) in struct_value.pairs.iter() {
        match key.arc_str().as_ref() {
          "ns" => {
            ns = Some(NsEntry::try_from(value).map_err(|e| format!("{file_name}/:ns: {e}"))?);
          }
          "defs" => {
            let Edn::Map(defs_map) = value else {
              return Err(format!(
                "{file_name}: failed to parse `:defs` as map: expected map; got {}",
                format_edn_preview(value)
              ));
            };
            defs.reserve(defs_map.0.len());
            for (def_key, def_value) in defs_map.0.iter() {
              let def_name = parse_snapshot_identifier_key(def_key, &format!("{file_name}/:defs"))?;
              let owner = format!("{file_name}/{def_name}");
              let entry = parse_code_entry_with_context(def_value, &owner)?;
              insert_snapshot_identifier(&mut defs, def_name, entry, &format!("{file_name}/:defs"))?;
            }
          }
          _ => {}
        }
      }

      Ok(FileInSnapShot {
        ns: ns.ok_or_else(|| format!("{file_name}: missing `:ns` field in FileEntry"))?,
        defs,
      })
    }
    other => Err(format!(
      "{file_name}: expected FileEntry map/struct, got {}",
      format_edn_preview(other)
    )),
  }
}

pub(super) fn parse_files_with_context(data: &Edn) -> Result<HashMap<String, FileInSnapShot>, String> {
  let Edn::Map(files_map) = data else {
    return Err(format!(
      "failed to parse snapshot `:files` as map: expected map; got {}",
      format_edn_preview(data)
    ));
  };
  let mut files = HashMap::with_capacity(files_map.0.len());
  for (file_key, file_value) in files_map.0.iter() {
    let file_name = parse_snapshot_identifier_key(file_key, "snapshot/:files")?;
    let file = parse_file_in_snapshot_with_context(file_value, &file_name)?;
    insert_snapshot_identifier(&mut files, file_name, file, "snapshot/:files")?;
  }
  Ok(files)
}

pub(super) fn parse_file_for_format_with_context(
  data: Edn,
  file_name: &str,
  migration: &mut SnapshotFormatMigration,
) -> Result<FileInSnapShot, String> {
  let (ns_value, defs_value) = match &data {
    Edn::Map(map) => (
      map.get(&Edn::tag("ns")).or_else(|| map.get(&Edn::str("ns"))),
      map.get(&Edn::tag("defs")).or_else(|| map.get(&Edn::str("defs"))),
    ),
    Edn::Struct(struct_value) => (
      struct_value
        .pairs
        .iter()
        .find(|(key, _)| key.ref_str() == "ns")
        .map(|(_, value)| value),
      struct_value
        .pairs
        .iter()
        .find(|(key, _)| key.ref_str() == "defs")
        .map(|(_, value)| value),
    ),
    other => {
      return Err(format!(
        "{file_name}: expected FileEntry map/struct, got {}",
        format_edn_preview(other)
      ));
    }
  };
  let ns_value = ns_value.ok_or_else(|| format!("{file_name}: missing `:ns` field in FileEntry"))?;
  let defs_value = defs_value.ok_or_else(|| format!("{file_name}: missing `:defs` field in FileEntry"))?;
  let ns = match ns_value {
    Edn::Quote(code) => {
      migration.direct_quote_namespaces += 1;
      NsEntry {
        doc: String::new(),
        code: code.clone(),
      }
    }
    modern => modern.to_owned().try_into().map_err(|e: String| format!("{file_name}/:ns: {e}"))?,
  };

  let defs_map = defs_value.view_map().map_err(|e| {
    format!(
      "{file_name}: failed to parse `:defs` as map: {e}; got {}",
      format_edn_preview(defs_value)
    )
  })?;
  let mut defs = HashMap::with_capacity(defs_map.0.len());
  for (def_key, def_value) in defs_map.0.iter() {
    let def_name = parse_snapshot_identifier_key(def_key, &format!("{file_name}/:defs"))?;
    let owner = format!("{file_name}/{def_name}");
    let entry = match def_value {
      Edn::Quote(code) => {
        migration.direct_quote_definitions += 1;
        let mut entry = CodeEntry::from_code(code.clone());
        if let Some(schema) = conservative_macro_schema(code, &owner)? {
          entry.schema = schema;
        }
        entry
      }
      modern => parse_code_entry_with_context(modern, &owner)?,
    };
    insert_snapshot_identifier(&mut defs, def_name, entry, &format!("{file_name}/:defs"))?;
  }
  Ok(FileInSnapShot { ns, defs })
}

pub(super) fn parse_files_for_format_with_context(
  data: &Edn,
  migration: &mut SnapshotFormatMigration,
) -> Result<HashMap<String, FileInSnapShot>, String> {
  let files_map = data
    .view_map()
    .map_err(|e| format!("failed to parse snapshot `:files` as map: {e}; got {}", format_edn_preview(data)))?;
  let mut files = HashMap::with_capacity(files_map.0.len());
  for (file_key, file_value) in files_map.0.iter() {
    let file_name = parse_snapshot_identifier_key(file_key, "snapshot/:files")?;
    let file = parse_file_for_format_with_context(file_value.to_owned(), &file_name, migration)?;
    insert_snapshot_identifier(&mut files, file_name, file, "snapshot/:files")?;
  }
  Ok(files)
}

/// Namespaces built at load time instead of read from the Snapshot `:files`,
/// such as `<package>.$meta` with the runtime `calcit-filename` / `calcit-dirname`.
pub fn is_generated_namespace(ns: &str) -> bool {
  ns.ends_with(".$meta")
}

pub fn gen_meta_ns(ns: &str, path: &str) -> FileInSnapShot {
  let path_data = Path::new(path);
  let parent = path_data.parent().unwrap_or_else(|| Path::new("."));
  let parent_str = parent.to_string_lossy();

  // Both generated values are string literals, so they carry the String
  // schema instead of the Dynamic default; tools such as `analyze weak-types`
  // would otherwise ask users to rewrite definitions they cannot edit (#2576).
  let string_def = |name: &str, value: &str| {
    let mut entry = CodeEntry::from_code(vec!["def", name, &format!("|{}", value.escape_default())].into());
    entry.schema = Arc::new(CalcitTypeAnnotation::String);
    entry
  };
  let def_dict: HashMap<String, CodeEntry> = HashMap::from_iter([
    ("calcit-filename".into(), string_def("calcit-filename", path)),
    ("calcit-dirname".into(), string_def("calcit-dirname", &parent_str)),
  ]);

  FileInSnapShot {
    ns: NsEntry {
      doc: "".to_owned(),
      code: vec!["ns", ns].into(),
    },
    defs: def_dict,
  }
}

impl Default for Snapshot {
  fn default() -> Snapshot {
    let default_entry = SnapshotEntry {
      mode: SnapshotRunMode::Native,
      init_fn: "app.main/main!".into(),
      reload_fn: "app.main/reload!".into(),
      description: String::new(),
      modules: vec![],
      type_slots: HashMap::new(),
      feature_policy: HashMap::new(),
      target: None,
    };
    Snapshot {
      package: "app".into(),
      about: Some(SNAPSHOT_ABOUT_MESSAGE.to_string()),
      version: default_version(),
      targets: Vec::new(),
      entries: HashMap::from([(DEFAULT_ENTRY_NAME.to_owned(), default_entry)]),
      verification: VerificationConfig::default(),
      files: HashMap::new(),
      active_entry: default_active_entry(),
    }
  }
}

/// Keywords that introduce a named top-level definition in Calcit.
/// When a snippet contains multiple such forms, each is extracted as its own
/// `CodeEntry` so the type-checker can inspect them individually (no-run mode).
pub(super) const TOP_LEVEL_DEF_HEADS: &[&str] = &[
  "def",
  "defn",
  "defwasm-export",
  "defwasm-import",
  "defcomp",
  "defeffect",
  "defref",
  "defstruct",
  "defenum",
  "defunion",
  "deftrait",
  "defexternal",
  "defexternal-union",
  "defimpl",
  "deftype",
  "defmacro",
];

/// Extract the binding name from a top-level definition form.
/// Returns `Some(name)` for recognised `(def name ...)` / `(defn name args ...)` etc.
/// Bare `defimpl` forms do not bind a named type or value under the implementing
/// type's name, so they receive a synthetic per-entry name to avoid overwriting
/// the type declaration or earlier implementations.
pub(super) fn extract_def_name(items: &[Cirru], index: usize) -> Option<String> {
  match (items.first(), items.get(1)) {
    (Some(Cirru::Leaf(head)), Some(Cirru::Leaf(name))) if TOP_LEVEL_DEF_HEADS.contains(&head.as_ref()) => {
      if head.as_ref() == "defimpl" {
        Some(format!("__defimpl_{name}_{index}"))
      } else {
        Some(name.as_ref().to_owned())
      }
    }
    _ => None,
  }
}

/// Synthetic snippet entry points are reviewed open boundaries: their
/// argument shape is fixed even though an ad-hoc expression may return any
/// value. Keeping that distinction explicit lets default strict diagnostics
/// validate `eval` bodies without rejecting the wrapper itself.
/// The synthesized `main!` of an eval snippet is the program boundary: it may
/// print, read files or touch Refs, so it declares `:state` and `:io` (#2726).
pub(super) fn snippet_runtime_entry(code: Cirru) -> CodeEntry {
  let mut entry = CodeEntry::from_code(code);
  entry.schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: crate::calcit::FnOpenReasonNote(Some(crate::calcit::FnOpenReason::Host)),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: DYNAMIC_TYPE.clone(),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::from([EdnTag::new("state"), EdnTag::new("io")])),
  })));
  entry
}

fn snippet_noop_entry(name: &str) -> CodeEntry {
  let mut entry = CodeEntry::from_code(vec![Cirru::leaf("defn"), name.into(), Cirru::List(vec![]), Cirru::leaf("&unit")].into());
  entry.schema = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types: vec![],
    return_type: Arc::new(CalcitTypeAnnotation::Unit),
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::from([EdnTag::new("state"), EdnTag::new("io")])),
  })));
  entry
}

pub fn create_file_from_snippet(raw: &str) -> Result<FileInSnapShot, String> {
  match cirru_parser::parse(raw) {
    Ok(lines) => {
      let mut ns_code: Cirru = vec!["ns", "app.main"].into();
      let mut body_start = 0;
      if let Some(Cirru::List(items)) = lines.first()
        && let Some(Cirru::Leaf(head)) = items.first()
        && &**head == "ns"
      {
        if items.len() < 2 {
          return Err("Invalid `ns` expression in snippet: expected namespace after `ns`".to_string());
        }
        let mut merged_ns = vec![Cirru::leaf("ns"), Cirru::leaf("app.main")];
        merged_ns.extend(items.iter().skip(2).cloned());
        ns_code = Cirru::List(merged_ns);
        body_start = 1;
      }

      let body_lines: Vec<Cirru> = lines.into_iter().skip(body_start).collect();

      // Promote top-level definitions (def/defn/defstruct/defenum/defunion/deftrait/defimpl/…)
      // to their own CodeEntry, and collect any remaining top-level expressions into `main!`.
      // This lets both multi-def documentation snippets and eval blocks declare nominal types
      // at module top level alongside executable assertions.
      let mut def_dict: HashMap<String, CodeEntry> = HashMap::with_capacity(body_lines.len() + 2);
      let mut expr_lines: Vec<Cirru> = Vec::new();

      for (idx, line) in body_lines.into_iter().enumerate() {
        if let Cirru::List(ref items) = line
          && matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == ";")
        {
          continue;
        }
        if let Cirru::List(ref items) = line
          && matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "defrecord")
        {
          return Err("`defrecord` was removed in 0.63.0; use `defstruct` instead".to_owned());
        }
        if let Cirru::List(ref items) = line
          && let Some(name) = extract_def_name(items, idx)
        {
          let (normalized_code, generated_ffi) = normalize_entry_external(line, None, &name)?;
          let mut entry = CodeEntry::from_code(normalized_code);
          entry.ffi = generated_ffi;
          def_dict.insert(name, entry);
        } else {
          expr_lines.push(line);
        }
      }

      if !expr_lines.is_empty() {
        if def_dict.contains_key("main!") {
          return Err("Snippet cannot define both `defn main!` and top-level executable expressions".to_owned());
        }
        let mut func_code = vec![Cirru::leaf("defn"), "main!".into(), Cirru::List(vec![])];
        func_code.extend(expr_lines);
        def_dict.insert("main!".into(), snippet_runtime_entry(Cirru::List(func_code)));
      }

      def_dict.entry("main!".to_string()).or_insert_with(|| snippet_noop_entry("main!"));
      def_dict
        .entry("reload!".to_string())
        .or_insert_with(|| snippet_noop_entry("reload!"));

      Ok(FileInSnapShot {
        ns: NsEntry {
          doc: "".to_owned(),
          code: ns_code,
        },
        defs: def_dict,
      })
    }
    Err(e) => {
      eprintln!("\nFailed to parse code snippet:");
      eprintln!("{}", e.format_detailed(Some(raw)));
      Err("Failed to parse code snippet".to_string())
    }
  }
}

/// One definition entry inside `added-defs` / `changed-defs` of an
/// incremental change file (`.compact-inc.cirru`).
///
/// Two payload shapes are accepted:
///
/// - `Entry`: a full `%{} CodeEntry` record (or `{} (:code ..) ..` map), parsed by
///   the same loader as the full Snapshot. Applying it replaces code *and*
///   every runtime metadata field (`:schema`, `:doc`, `:examples`, `:ffi`,
///   `:tags`), so the incremental state matches a cold start of the same entry.
///   An entry whose code is unchanged expresses a metadata-only change.
/// - `Code`: the legacy bare quoted code. It only carries code, so applying it
///   keeps the definition's current in-memory metadata for `changed-defs` and
///   starts an `added-defs` definition with empty metadata (Dynamic schema, no
///   doc/examples/ffi/tags). The watcher never writes the full Snapshot, so the
///   metadata stored there is never dropped or overwritten by either shape.
#[derive(Debug, PartialEq, Clone, Eq)]
pub enum DefinitionChange {
  Code(Cirru),
  Entry(CodeEntry),
}

impl DefinitionChange {
  pub fn code(&self) -> &Cirru {
    match self {
      DefinitionChange::Code(code) => code,
      DefinitionChange::Entry(entry) => &entry.code,
    }
  }

  pub fn is_code_only(&self) -> bool {
    matches!(self, DefinitionChange::Code(_))
  }
}

impl From<Cirru> for DefinitionChange {
  fn from(code: Cirru) -> Self {
    DefinitionChange::Code(code)
  }
}

impl From<CodeEntry> for DefinitionChange {
  fn from(entry: CodeEntry) -> Self {
    DefinitionChange::Entry(entry)
  }
}

impl From<&DefinitionChange> for Edn {
  fn from(data: &DefinitionChange) -> Edn {
    match data {
      DefinitionChange::Code(code) => Edn::Quote(code.to_owned()),
      DefinitionChange::Entry(entry) => Edn::from(entry),
    }
  }
}

pub(super) fn parse_definition_change(value: Edn, owner: &str) -> Result<DefinitionChange, String> {
  match value {
    Edn::Quote(code) => Ok(DefinitionChange::Code(code)),
    value @ (Edn::Struct(_) | Edn::Map(_)) => parse_code_entry_with_context(&value, owner).map(DefinitionChange::Entry),
    other => Err(format!(
      "{owner}: expected quoted code or a CodeEntry record, got: {}",
      format_edn_display(&other)
    )),
  }
}

pub(super) fn parse_definition_changes(value: Edn, field: &str) -> Result<HashMap<String, DefinitionChange>, String> {
  match value {
    Edn::Nil => Ok(HashMap::new()),
    Edn::Map(map) => {
      let mut defs = HashMap::with_capacity(map.0.len());
      for (key, value) in map.0 {
        // Same identifier rules as `:defs` in a full Snapshot.
        let name = parse_snapshot_identifier_key(&key, field)?;
        let change = parse_definition_change(value, &format!("{field}/{name}"))?;
        insert_snapshot_identifier(&mut defs, name, change, field)?;
      }
      Ok(defs)
    }
    other => Err(format!("{field}: expected a map, got: {}", format_edn_display(&other))),
  }
}

/// Apply the cold-start strict `defmacro` schema check to every full
/// `CodeEntry` carried by an incremental change, so a definition the next cold
/// start would reject is not accepted by `cr watch` either. Legacy code-only
/// entries carry no schema and are not checked here.
pub fn validate_incremental_macro_schemas(changes: &ChangesDict) -> Result<(), String> {
  const PATH: &str = ".compact-inc.cirru";
  let mut added = changes.added.keys().collect::<Vec<_>>();
  added.sort_unstable();
  for ns in added {
    let file = &changes.added[ns];
    let mut defs = file.defs.keys().collect::<Vec<_>>();
    defs.sort_unstable();
    for def in defs {
      validate_strict_macro_schema(&file.defs[def], ns, def, PATH)?;
    }
  }
  let mut namespaces = changes.changed.keys().collect::<Vec<_>>();
  namespaces.sort_unstable();
  for ns in namespaces {
    let info = &changes.changed[ns];
    let mut defs = info.added_defs.iter().chain(info.changed_defs.iter()).collect::<Vec<_>>();
    defs.sort_unstable_by(|a, b| a.0.cmp(b.0));
    for (def, change) in defs {
      if let DefinitionChange::Entry(entry) = change {
        validate_strict_macro_schema(entry, ns, def, PATH)?;
      }
    }
  }
  Ok(())
}

pub(super) fn definition_changes_to_edn(defs: &HashMap<String, DefinitionChange>) -> Edn {
  Edn::Map(EdnMapView(
    defs.iter().map(|(name, def)| (Edn::str(&**name), Edn::from(def))).collect(),
  ))
}

#[derive(Debug, PartialEq, Clone, Eq)]
pub struct FileChangeInfo {
  pub ns: Option<Cirru>,
  pub added_defs: HashMap<String, DefinitionChange>,
  pub removed_defs: HashSet<String>,
  pub changed_defs: HashMap<String, DefinitionChange>,
}

impl FileChangeInfo {
  /// Number of `added-defs` / `changed-defs` entries that only carry legacy bare code.
  pub fn code_only_def_count(&self) -> usize {
    self
      .added_defs
      .values()
      .chain(self.changed_defs.values())
      .filter(|change| change.is_code_only())
      .count()
  }
}

impl From<&FileChangeInfo> for Edn {
  fn from(data: &FileChangeInfo) -> Edn {
    let mut map = EdnMapView::default();
    if let Some(ns) = &data.ns {
      map.insert_key("ns", Edn::Quote(ns.to_owned()));
    }

    if !data.added_defs.is_empty() {
      map.insert_key("added-defs", definition_changes_to_edn(&data.added_defs));
    }
    if !data.removed_defs.is_empty() {
      map.insert_key(
        "removed-defs",
        Edn::Set(EdnSetView(data.removed_defs.iter().map(|s| Edn::str(&**s)).collect())),
      );
    }
    if !data.changed_defs.is_empty() {
      map.insert_key("changed-defs", definition_changes_to_edn(&data.changed_defs));
    }
    map.into()
  }
}

impl From<FileChangeInfo> for Edn {
  fn from(data: FileChangeInfo) -> Edn {
    // call previous implementation to convert
    (&data).into()
  }
}

impl TryFrom<Edn> for FileChangeInfo {
  type Error = String;

  fn try_from(data: Edn) -> Result<Self, Self::Error> {
    let data = data.view_map()?;
    Ok(Self {
      ns: match data.get_or_nil("ns") {
        Edn::Nil => None,
        ns => Some(ns.try_into()?),
      },
      added_defs: parse_definition_changes(data.get_or_nil("added-defs"), "added-defs")?,
      removed_defs: data.get_or_nil("removed-defs").try_into()?,
      changed_defs: parse_definition_changes(data.get_or_nil("changed-defs"), "changed-defs")?,
    })
  }
}

/// Incremental change dictionary read from `.compact-inc.cirru` by `cr watch`.
/// See [`DefinitionChange`] for the accepted per-definition payloads.
#[derive(Debug, PartialEq, Clone, Eq, Default)]
pub struct ChangesDict {
  pub added: HashMap<Arc<str>, FileInSnapShot>,
  pub removed: HashSet<Arc<str>>,
  pub changed: HashMap<Arc<str>, FileChangeInfo>,
}

impl ChangesDict {
  pub fn is_empty(&self) -> bool {
    self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
  }
}

impl TryFrom<Edn> for ChangesDict {
  type Error = String;

  fn try_from(data: Edn) -> Result<Self, Self::Error> {
    let data = data.view_map()?;
    Ok(Self {
      added: data.get_or_nil("added").try_into()?,
      changed: data.get_or_nil("changed").try_into()?,
      removed: data.get_or_nil("removed").try_into()?,
    })
  }
}

impl TryFrom<ChangesDict> for Edn {
  type Error = String;

  fn try_from(x: ChangesDict) -> Result<Edn, Self::Error> {
    let mut map = EdnMapView::default();
    map.insert_key("added", x.added.into());
    map.insert_key("changed", x.changed.into());
    map.insert_key("removed", x.removed.into());
    Ok(Edn::Map(map))
  }
}

/// A type-slot binding as written in a Snapshot: the symbol of a full
/// `namespace/definition` path, or `Dynamic` for the explicit opt-out.
pub fn type_slot_value_edn(type_path: &str) -> Edn {
  if type_path == ":dynamic" {
    Edn::Symbol(Arc::from("Dynamic"))
  } else {
    Edn::Symbol(Arc::from(type_path))
  }
}

/// A schema uses a type slot that the selected entry leaves unbound or binds
/// to `Dynamic`. A warning (`W_UNBOUND_TYPE_SLOT`) in 0.36.x; an error since
/// 0.37.0, in every check mode and for dependency code too.
pub const UNBOUND_TYPE_SLOT_ERROR: &str = "E_UNBOUND_TYPE_SLOT";

/// Legacy spellings in the raw `:type-slots` map of one entry: a binding
/// written as a string (`|app.schema/Op`) instead of a symbol, or a slot name
/// written as a string or symbol instead of a tag. `edit format` rewrites both.
pub fn collect_type_slot_spelling_hits(data: &Edn, entry_name: &str) -> Vec<String> {
  fn find<'a>(map: &'a EdnMapView, key: &str) -> Option<&'a Edn> {
    map.get(&Edn::tag(key)).or_else(|| map.get(&Edn::str(key)))
  }
  let Edn::Map(root) = data else { return vec![] };
  let Some(Edn::Map(entries)) = find(root, "entries") else {
    return vec![];
  };
  let Some(Edn::Map(entry)) = find(entries, entry_name) else {
    return vec![];
  };
  let Some(Edn::Map(slots)) = find(entry, "type-slots") else {
    return vec![];
  };
  let mut hits = vec![];
  for (raw_slot, raw_type) in slots.0.iter() {
    let slot = match raw_slot {
      Edn::Tag(tag) => tag.ref_str().to_owned(),
      Edn::Str(text) | Edn::Symbol(text) => {
        let name = text.trim_start_matches(':');
        hits.push(format!("type slot name `{text}` should be written as the tag `:{name}`"));
        name.to_owned()
      }
      _ => continue,
    };
    match raw_type {
      Edn::Str(text) => hits.push(format!(
        "type slot `:{slot}` is bound with the string `|{text}`; write the symbol `{text}` instead"
      )),
      Edn::Tag(tag) if tag.ref_str() == "dynamic" => hits.push(format!(
        "type slot `:{slot}` is bound with the tag `:dynamic`; write the symbol `Dynamic` instead"
      )),
      _ => {}
    }
  }
  hits.sort();
  hits
}

pub(super) fn type_slots_to_edn(type_slots: &HashMap<String, String>) -> Edn {
  let mut slots_map = EdnMapView::default();
  let mut slots: Vec<(&String, &String)> = type_slots.iter().collect();
  slots.sort_by_key(|(slot, _)| *slot);
  for (slot, type_path) in slots {
    slots_map.insert_key(slot.as_str(), type_slot_value_edn(type_path));
  }
  slots_map.into()
}

pub(super) fn feature_policy_to_edn(feature_policy: &HashMap<String, FeaturePolicy>) -> Edn {
  let mut policies = EdnMapView::default();
  let mut items = feature_policy.iter().collect::<Vec<_>>();
  items.sort_by_key(|(feature, _)| *feature);
  for (feature, policy) in items {
    policies.insert_key(feature.as_str(), Edn::tag(policy.as_str()));
  }
  policies.into()
}
