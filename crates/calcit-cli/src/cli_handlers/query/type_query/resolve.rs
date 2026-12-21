//! Program preparation, type annotation parsing, nominal/definition resolution,
//! and canonical type formatting for static type queries.

use super::super::is_core_namespace;
use super::super::schema::normalize_single_schema_display;
use calcit_core::CalcitTypeAnnotation;
use calcit_core::calcit::LocatedWarning;
use calcit_core::call_stack::CallStackList;
use calcit_core::data::cirru::code_to_calcit;
use calcit_core::snapshot;
use calcit_core::{program, runner};
use cirru_parser::Cirru;
use std::cell::RefCell;
use std::sync::Arc;

/// Populate `PROGRAM_CODE_DATA` for static queries without eagerly compiling
/// all builtin impl tables (`&init-builtin-impls!`). Preprocessing and method
/// contract resolution compile only the specific impl tables they touch on demand.
pub fn prepare_program_code_data_for_query(snapshot: &snapshot::Snapshot) -> Result<(), String> {
  program::clear_runtime_caches_for_reload(Arc::from("query.type"), Arc::from("query.type"), true)?;
  let mut program_data = program::PROGRAM_CODE_DATA
    .write()
    .map_err(|_| "Failed to open program data".to_owned())?;
  *program_data = program::extract_program_data(snapshot)?;
  Ok(())
}

pub fn prepare_program_for_type_query(snapshot: &snapshot::Snapshot) -> Result<(), String> {
  prepare_program_code_data_for_query(snapshot)?;

  let warnings = RefCell::<Vec<LocatedWarning>>::new(vec![]);
  runner::preprocess::ensure_ns_def_compiled(
    calcit_core::calcit::CORE_NS,
    calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
    &warnings,
    &CallStackList::default(),
  )
  .map_err(|error| error.msg)
}

pub(in super::super) fn parse_type_annotation_query(target: &str) -> Result<Arc<CalcitTypeAnnotation>, String> {
  const LEGACY_SIMPLE_TYPES: &[&str] = &[
    "bool",
    "number",
    "string",
    "symbol",
    "tag",
    "list",
    "map",
    "set",
    "tuple",
    "fn",
    "ref",
    "buffer",
    "cirru-quote",
    "unit",
    "nil",
    "js-object",
    "dynamic",
  ];

  let trimmed = target.trim();
  if trimmed.is_empty() {
    return Err("Type query cannot be empty".to_owned());
  }
  if matches!(trimmed.trim_start_matches('\''), "any" | ":any") {
    return Err(format!(
      "[{}] `{trimmed}` is retired; `:any` is no longer a valid type alias. Use `Dynamic` only for genuinely dynamic boundaries, or use `:generics`/TypeVar or trait `:where` for polymorphism.",
      snapshot::LEGACY_TYPE_SYNTAX_CODE,
    ));
  }
  if trimmed.starts_with('(') {
    return Err(format!(
      "Type annotation `{target}` has an extra outer parenthesis layer. Use Cirru directly, for example `List Number`."
    ));
  }
  if !trimmed.chars().any(char::is_whitespace) {
    let is_quoted_symbol = trimmed.starts_with('\'');
    let name = trimmed.strip_prefix(':').or_else(|| trimmed.strip_prefix('\'')).unwrap_or(trimmed);
    let is_legacy_type_name = LEGACY_SIMPLE_TYPES.contains(&name);
    let is_builtin_type_symbol = (is_quoted_symbol || !trimmed.starts_with(':'))
      && !name.starts_with(':')
      && !name.starts_with('\'')
      && CalcitTypeAnnotation::canonical_type_symbol_name(name).is_some()
      // Constructors that need a payload have no bare meaning.
      && !matches!(name, "Optional" | "JsNullish" | "Variadic" | "Dyn");
    if !is_legacy_type_name && !is_builtin_type_symbol {
      return Err(format!(
        "Unknown builtin type `{target}`. Use a builtin type name such as `Number`, a type expression such as `List Number`, or `namespace/definition`."
      ));
    }
    return Ok(Arc::new(CalcitTypeAnnotation::from_tag_name(name)));
  }

  let nodes = cirru_parser::parse(trimmed).map_err(|error| format!("Failed to parse type annotation `{target}`: {error}"))?;
  if nodes.len() != 1 {
    return Err(format!("Type annotation must contain exactly one expression, got {}", nodes.len()));
  }
  // A bare compact type such as `List Number` reads the same as `quote $ List Number` in code.
  let node = match &nodes[0] {
    // Qualified heads such as `calcit.core/Option` are type names too.
    Cirru::List(items)
      if matches!(items.first(), Some(Cirru::Leaf(head))
        if head.rsplit('/').next().is_some_and(|name| name.starts_with(|c: char| c.is_ascii_uppercase()))) =>
    {
      Cirru::List(vec![Cirru::leaf("quote"), nodes[0].clone()])
    }
    other => other.clone(),
  };
  let form = code_to_calcit(&node, "query.type", "target", vec![])?;
  if snapshot::find_legacy_any_in_type(&node).is_some() {
    return Err(format!(
      "[{}] `{target}` uses retired `:any` type syntax; write `Dynamic` only for genuinely dynamic boundaries, or use `:generics`/TypeVar or trait `:where` for polymorphism.",
      snapshot::LEGACY_TYPE_SYNTAX_CODE,
    ));
  }
  if let Some(error) = calcit_core::calcit::compact_type_syntax_error(&form) {
    return Err(format!("Invalid type expression `{target}`: {error}"));
  }
  Ok(CalcitTypeAnnotation::parse_type_annotation_form(&form))
}

pub(super) fn definition_type_query_target(target: &str) -> Option<(&str, &str)> {
  let (namespace, definition) = target.split_once('/')?;
  if namespace.is_empty() || definition.is_empty() || target.chars().any(char::is_whitespace) {
    None
  } else {
    Some((namespace, definition))
  }
}

fn code_has_definition_head(code: &Cirru, heads: &[&str]) -> bool {
  let Cirru::List(items) = code else {
    return false;
  };
  match items.first() {
    Some(Cirru::Leaf(head)) if heads.contains(&head.as_ref()) => true,
    Some(Cirru::Leaf(head)) if head.as_ref() == "def" => items.get(2).is_some_and(|rhs| code_has_definition_head(rhs, heads)),
    _ => false,
  }
}

pub(in super::super) fn is_nominal_type_definition_entry(entry: &snapshot::CodeEntry) -> bool {
  if matches!(
    entry.schema.as_ref(),
    CalcitTypeAnnotation::OpenFamily(
      calcit_core::OpenTypeFamily::StructDef | calcit_core::OpenTypeFamily::EnumDef | calcit_core::OpenTypeFamily::UnionDef
    )
  ) {
    return true;
  }
  code_has_definition_head(
    &entry.code,
    &[
      "defstruct",
      "defenum",
      "defunion",
      "defexternal-union",
      "&struct-def:new",
      "&enum-def:new",
      "&union-def:new",
      "impl-traits",
    ],
  )
}

pub(in super::super) fn is_trait_definition_entry(entry: &snapshot::CodeEntry) -> bool {
  if matches!(
    entry.schema.as_ref(),
    CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::TraitDef)
  ) {
    return true;
  }
  code_has_definition_head(&entry.code, &["deftrait", "defexternal", "&trait:new"])
}

pub(in super::super) fn is_type_alias_definition_entry(entry: &snapshot::CodeEntry) -> bool {
  code_has_definition_head(&entry.code, &["deftype"])
}

pub(in super::super) fn is_nominal_or_alias_type_entry(entry: &snapshot::CodeEntry) -> bool {
  is_nominal_type_definition_entry(entry) || is_trait_definition_entry(entry) || is_type_alias_definition_entry(entry)
}

pub(super) fn is_bare_type_identifier(trimmed: &str) -> bool {
  !trimmed.is_empty()
    && !trimmed.chars().any(char::is_whitespace)
    && !trimmed.contains('/')
    && !trimmed.starts_with([':', '\'', '(', '&'])
    && !matches!(trimmed, "any" | "Optional" | "JsNullish" | "Variadic" | "Dyn")
}

fn find_project_type_matches(snapshot: &snapshot::Snapshot, name: &str) -> Vec<(String, String)> {
  let mut matches = Vec::new();
  for (namespace, file) in &snapshot.files {
    if is_core_namespace(namespace) || namespace == "calcit.$meta" {
      continue;
    }
    if let Some(entry) = file.defs.get(name)
      && is_nominal_or_alias_type_entry(entry)
    {
      matches.push((namespace.to_string(), name.to_owned()));
    }
  }
  matches.sort();
  matches
}

fn find_case_insensitive_type_suggestions(snapshot: &snapshot::Snapshot, name: &str) -> Vec<String> {
  let needle = name.to_ascii_lowercase();
  let mut suggestions = Vec::new();
  for (namespace, file) in &snapshot.files {
    if namespace == "calcit.$meta" {
      continue;
    }
    for (def_name, entry) in &file.defs {
      if def_name.starts_with('&') || !is_nominal_or_alias_type_entry(entry) {
        continue;
      }
      if def_name.to_ascii_lowercase() == needle {
        suggestions.push(format!("{namespace}/{def_name}"));
      }
    }
  }
  suggestions.sort();
  suggestions
}

fn format_ambiguous_type_error(name: &str, context: Option<&str>, matches: &[(String, String)]) -> String {
  let candidates = matches
    .iter()
    .map(|(ns, def)| format!("`{ns}/{def}`"))
    .collect::<Vec<_>>()
    .join(", ");
  match context {
    Some(expr) => format!(
      "Ambiguous type `{name}` in `{expr}`. Multiple matching definitions found: {candidates}. Specify a qualified `namespace/definition`."
    ),
    None => {
      format!("Ambiguous type `{name}`. Multiple matching definitions found: {candidates}. Specify a qualified `namespace/definition`.")
    }
  }
}

fn format_unknown_type_error(snapshot: &snapshot::Snapshot, name: &str, context: Option<&str>) -> String {
  let suggestions = find_case_insensitive_type_suggestions(snapshot, name);
  let suggestion_hint = if suggestions.is_empty() {
    String::new()
  } else {
    let rendered = suggestions.iter().map(|item| format!("`{item}`")).collect::<Vec<_>>().join(", ");
    format!(" Did you mean: {rendered}?")
  };
  match context {
    Some(expr) => format!(
      "Unknown type `{name}` in `{expr}`.{suggestion_hint} Use a builtin type name such as `Number`, a core type such as `Option`, a type expression such as `List Number`, or `namespace/definition`."
    ),
    None => format!(
      "Unknown type `{name}`.{suggestion_hint} Use a builtin type name such as `Number`, a core type such as `Option`, a type expression such as `List Number`, or `namespace/definition`."
    ),
  }
}

pub(crate) fn resolve_definition_type_query(
  snapshot: &snapshot::Snapshot,
  namespace: &str,
  definition: &str,
) -> Result<(Arc<CalcitTypeAnnotation>, &'static str), String> {
  let target = format!("{namespace}/{definition}");
  let file = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace `{namespace}` not found"))?;
  let entry = file
    .defs
    .get(definition)
    .ok_or_else(|| format!("Definition `{target}` not found"))?;

  if let Some(trait_type) = runner::preprocess::resolve_source_trait_instance_type(namespace, definition) {
    return Ok((trait_type, "source trait definition"));
  }

  if is_type_alias_definition_entry(entry) {
    let type_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(target.as_str()), Arc::new(vec![])));
    let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&type_ref);
    if expanded.as_ref() != type_ref.as_ref() {
      return Ok((expanded, "type alias definition"));
    }
  }

  let annotation = program::lookup_def_schema(namespace, definition);
  let is_data_definition_marker = matches!(
    annotation.as_ref(),
    CalcitTypeAnnotation::OpenFamily(
      calcit_core::OpenTypeFamily::StructDef | calcit_core::OpenTypeFamily::EnumDef | calcit_core::OpenTypeFamily::UnionDef
    )
  );
  if !matches!(annotation.as_ref(), CalcitTypeAnnotation::Dynamic) && !is_data_definition_marker {
    return Ok((annotation, "definition schema"));
  }

  if is_data_definition_marker && let Some(inferred) = runner::preprocess::resolve_core_nominal_instance_type(namespace, definition) {
    return Ok((inferred, "resolved core nominal definition"));
  }

  let symbol = code_to_calcit(&Cirru::Leaf(Arc::from(definition)), namespace, "&query:type", vec![])?;
  if let Some(inferred) = runner::preprocess::infer_static_type_from_expr(&symbol)
    && !matches!(inferred.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    // A named type query describes instances; expression inference keeps
    // the imported definition object distinct from those instances.
    if matches!(
      inferred.as_ref(),
      CalcitTypeAnnotation::StructDef(_)
        | CalcitTypeAnnotation::EnumDef(_)
        | CalcitTypeAnnotation::Union(_)
        | CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::UnionDef)
    ) {
      return Ok((
        Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(target.as_str()), Arc::new(vec![]))),
        "definition inference",
      ));
    }
    return Ok((inferred, "definition inference"));
  }

  let type_ref = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(target.as_str()), Arc::new(vec![])));
  if type_ref.resolve_to_union().is_some() {
    return Ok((type_ref, "definition inference"));
  }

  Err(format!(
    "Definition `{target}` has neither an explicit schema nor an inferable static type. Add a schema or query a concrete type annotation such as `'Number`."
  ))
}

fn resolve_type_annotation_refs(
  snapshot: &snapshot::Snapshot,
  annotation: Arc<CalcitTypeAnnotation>,
  raw_target: &str,
) -> Result<Arc<CalcitTypeAnnotation>, String> {
  let resolve_child = |child: &Arc<CalcitTypeAnnotation>| resolve_type_annotation_refs(snapshot, child.clone(), raw_target);
  match annotation.as_ref() {
    CalcitTypeAnnotation::List(inner) => Ok(Arc::new(CalcitTypeAnnotation::List(resolve_child(inner)?))),
    CalcitTypeAnnotation::Set(inner) => Ok(Arc::new(CalcitTypeAnnotation::Set(resolve_child(inner)?))),
    CalcitTypeAnnotation::BufList(inner) => Ok(Arc::new(CalcitTypeAnnotation::BufList(resolve_child(inner)?))),
    CalcitTypeAnnotation::Nullable(inner) => Ok(Arc::new(CalcitTypeAnnotation::Nullable(resolve_child(inner)?))),
    CalcitTypeAnnotation::Variadic(inner) => Ok(Arc::new(CalcitTypeAnnotation::Variadic(resolve_child(inner)?))),
    CalcitTypeAnnotation::Ref(inner, note) => Ok(Arc::new(CalcitTypeAnnotation::Ref(resolve_child(inner)?, *note))),
    CalcitTypeAnnotation::Map(key, value) => Ok(Arc::new(CalcitTypeAnnotation::Map(resolve_child(key)?, resolve_child(value)?))),
    CalcitTypeAnnotation::Tuple(items) => {
      let resolved = items.iter().map(resolve_child).collect::<Result<Vec<_>, _>>()?;
      Ok(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(resolved))))
    }
    CalcitTypeAnnotation::Struct(def, args) => {
      let resolved = args.iter().map(resolve_child).collect::<Result<Vec<_>, _>>()?;
      Ok(Arc::new(CalcitTypeAnnotation::Struct(def.clone(), Arc::new(resolved))))
    }
    CalcitTypeAnnotation::Enum(def, args) => {
      let resolved = args.iter().map(resolve_child).collect::<Result<Vec<_>, _>>()?;
      Ok(Arc::new(CalcitTypeAnnotation::Enum(def.clone(), Arc::new(resolved))))
    }
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let resolved_args = args.iter().map(resolve_child).collect::<Result<Vec<_>, _>>()?;
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
      let qualified_ref = if stripped.contains('/') {
        Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(resolved_args)))
      } else if snapshot
        .files
        .get(calcit_core::calcit::CORE_NS)
        .and_then(|file| file.defs.get(stripped))
        .is_some_and(is_nominal_or_alias_type_entry)
      {
        Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from(format!("{}/{stripped}", calcit_core::calcit::CORE_NS)),
          Arc::new(resolved_args),
        ))
      } else {
        let project_matches = find_project_type_matches(snapshot, stripped);
        match project_matches.as_slice() {
          [(ns, def)] => Arc::new(CalcitTypeAnnotation::TypeRef(
            Arc::from(format!("{ns}/{def}")),
            Arc::new(resolved_args),
          )),
          [] => return Err(format_unknown_type_error(snapshot, stripped, Some(raw_target))),
          _ => return Err(format_ambiguous_type_error(stripped, Some(raw_target), &project_matches)),
        }
      };
      Ok(CalcitTypeAnnotation::expand_value_type_aliases(&qualified_ref))
    }
    CalcitTypeAnnotation::TypeVar(name) => {
      let stripped = name.trim_start_matches('\'');
      if snapshot
        .files
        .get(calcit_core::calcit::CORE_NS)
        .and_then(|file| file.defs.get(stripped))
        .is_some_and(is_nominal_or_alias_type_entry)
      {
        let qualified = Arc::new(CalcitTypeAnnotation::TypeRef(
          Arc::from(format!("{}/{stripped}", calcit_core::calcit::CORE_NS)),
          Arc::new(vec![]),
        ));
        return Ok(CalcitTypeAnnotation::expand_value_type_aliases(&qualified));
      }
      let project_matches = find_project_type_matches(snapshot, stripped);
      match project_matches.as_slice() {
        [(ns, def)] => {
          let qualified = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])));
          Ok(CalcitTypeAnnotation::expand_value_type_aliases(&qualified))
        }
        [] => Ok(annotation),
        _ => Err(format_ambiguous_type_error(stripped, Some(raw_target), &project_matches)),
      }
    }
    _ => Ok(annotation),
  }
}

pub(in super::super) fn resolve_type_query_target(
  snapshot: &snapshot::Snapshot,
  target: &str,
) -> Result<(Arc<CalcitTypeAnnotation>, &'static str), String> {
  if let Some((namespace, definition)) = definition_type_query_target(target) {
    return resolve_definition_type_query(snapshot, namespace, definition);
  }

  let trimmed = target.trim();
  match parse_type_annotation_query(target) {
    Ok(annotation) => {
      if trimmed.chars().any(char::is_whitespace) {
        let resolved = resolve_type_annotation_refs(snapshot, annotation, trimmed)?;
        Ok((resolved, "type annotation"))
      } else {
        Ok((annotation, "type annotation"))
      }
    }
    Err(parse_error) => {
      if !is_bare_type_identifier(trimmed) {
        return Err(parse_error);
      }
      if snapshot
        .files
        .get(calcit_core::calcit::CORE_NS)
        .and_then(|file| file.defs.get(trimmed))
        .is_some_and(is_nominal_or_alias_type_entry)
      {
        return resolve_definition_type_query(snapshot, calcit_core::calcit::CORE_NS, trimmed);
      }
      let project_matches = find_project_type_matches(snapshot, trimmed);
      match project_matches.as_slice() {
        [(ns, def)] => resolve_definition_type_query(snapshot, ns, def),
        [] => Err(format_unknown_type_error(snapshot, trimmed, None)),
        _ => Err(format_ambiguous_type_error(trimmed, None, &project_matches)),
      }
    }
  }
}

pub fn format_type_query_annotation(annotation: &CalcitTypeAnnotation) -> Result<String, String> {
  let edn = annotation.to_type_edn();
  match snapshot::compact_type_display(&edn) {
    Some(Cirru::Leaf(name)) => return Ok(name.to_string()),
    Some(compact) => {
      return cirru_parser::format(std::slice::from_ref(&compact), true.into())
        .map(normalize_single_schema_display)
        .map_err(|error| format!("Failed to format resolved type: {error}"));
    }
    None => {}
  }
  cirru_edn::format(&edn, true)
    .map(|text| {
      let rendered = text.trim();
      rendered.strip_prefix("do ").unwrap_or(rendered).to_owned()
    })
    .map_err(|error| format!("Failed to format resolved type: {error}"))
}
