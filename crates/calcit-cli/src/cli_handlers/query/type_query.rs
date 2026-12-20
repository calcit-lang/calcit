//! `query type` and `query type-at` handlers and static type inspection helpers.

use super::context::{
  ContextDiagnostic, ContextMethod, context_features, context_method, method_contract_fingerprint, render_context_method,
  render_type_query_methods,
};
use super::schema::normalize_single_schema_display;
use super::{
  QueryRenderFormat, SemanticQueryEnvelope, TYPE_AT_SCHEMA_VERSION, emit_query_structured, is_core_namespace,
  load_snapshot_or_core_for_namespace, load_snapshot_with_entry, parse_query_render_format, parse_target, semantic_revision,
};
use crate::cli_args::{QueryTypeAtCommand, QueryTypeCommand};
use crate::cli_handlers::common::{
  cirru_to_json_value, format_path, markdown_fenced_block, parse_path, print_cli_warning_block, resolve_definition_lookup, shell_quote,
};
use crate::cli_handlers::edit::navigate_to_path;
use crate::cli_handlers::stdout::cli_print as print;
use calcit_core::CalcitTypeAnnotation;
use calcit_core::calcit::{Calcit, CalcitFnTypeAnnotation, LocatedWarning};
use calcit_core::call_stack::CallStackList;
use calcit_core::core_snapshot;
use calcit_core::data::cirru::code_to_calcit;
use calcit_core::snapshot;
use calcit_core::{program, runner};
use cirru_parser::Cirru;
use serde::Serialize;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Serialize)]
pub(super) struct StructFieldShape {
  pub(super) name: String,
  pub(super) r#type: String,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct EnumVariantShape {
  pub(super) tag: String,
  pub(super) payload_types: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub(super) enum TypeShape {
  Struct {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    generics: Vec<String>,
    fields: Vec<StructFieldShape>,
  },
  Enum {
    #[serde(skip_serializing_if = "Vec::is_empty")]
    generics: Vec<String>,
    variants: Vec<EnumVariantShape>,
  },
  Union {
    members: Vec<String>,
  },
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct CompactTypeMethod {
  pub(super) name: String,
  pub(super) origin: String,
  pub(super) status: &'static str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) parameter_types: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) rest_type: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) return_type: Option<String>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(super) generics: Vec<String>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(super) bounds: Vec<String>,
  #[serde(skip_serializing_if = "Vec::is_empty")]
  pub(super) features: Vec<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) definition: Option<String>,
}

impl From<ContextMethod> for CompactTypeMethod {
  fn from(method: ContextMethod) -> Self {
    Self {
      name: method.name,
      origin: method.origin,
      status: method.status,
      parameter_types: method.parameter_types,
      rest_type: method.rest_type,
      return_type: method.return_type,
      generics: method.generics,
      bounds: method.bounds,
      features: method.features,
      definition: method.definition,
    }
  }
}

#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub(super) enum TypeQueryMethod {
  Full(ContextMethod),
  Compact(CompactTypeMethod),
}

#[derive(Debug, Serialize)]
pub(super) struct TypeQueryData {
  pub(super) target: String,
  pub(super) canonical_type: String,
  pub(super) resolved_from: &'static str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) kind: Option<&'static str>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) traits: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) shape: Option<TypeShape>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) requires: Option<Vec<String>>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) implementors: Option<Vec<String>>,
  pub(super) methods: Option<Vec<TypeQueryMethod>>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct TypeAtEvidence {
  pub(super) kind: String,
  pub(super) detail: String,
  pub(super) path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct TypeAtBinding {
  pub(super) name: String,
  pub(super) r#type: String,
  pub(super) path: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub(super) struct TypeAtLowering {
  pub(super) status: &'static str,
  pub(super) kind: &'static str,
  pub(super) source_head: Option<String>,
  pub(super) lowered_head: Option<String>,
  pub(super) detail: String,
}

#[derive(Debug, Serialize)]
pub(super) struct TypeAtData {
  pub(super) id: String,
  pub(super) path: String,
  pub(super) expression: String,
  pub(super) tree: serde_json::Value,
  pub(super) inferred_type: Option<String>,
  pub(super) expected_type: Option<String>,
  pub(super) expected_from: Option<String>,
  pub(super) confidence: &'static str,
  pub(super) dynamic_intent: Option<&'static str>,
  pub(super) evidence: Vec<TypeAtEvidence>,
  pub(super) bindings: Vec<TypeAtBinding>,
  pub(super) bindings_complete: bool,
  pub(super) static_methods: Option<Vec<ContextMethod>>,
  pub(super) lowering: TypeAtLowering,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub(super) enum TypeAtBatchItem {
  Ok(Box<TypeAtData>),
  Error { id: String, path: String, error: String },
}

#[derive(Debug, Serialize)]
pub(super) struct TypeAtBatchData {
  pub(super) id: String,
  pub(super) count: usize,
  pub(super) items: Vec<TypeAtBatchItem>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct AllBindingsEntry {
  pub(super) name: String,
  pub(super) r#type: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) path: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct NarrowedBindingEntry {
  pub(super) name: String,
  pub(super) r#type: String,
  pub(super) from_type: String,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) path: Option<String>,
}

#[derive(Debug, Serialize)]
pub(super) struct TypeAtAllBindingsData {
  pub(super) id: String,
  pub(super) parameters: Vec<AllBindingsEntry>,
  pub(super) locals: Vec<AllBindingsEntry>,
  pub(super) narrowed: Vec<NarrowedBindingEntry>,
  pub(super) return_type: Option<String>,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) declared_return_type: Option<String>,
}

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

pub(super) fn parse_type_annotation_query(target: &str) -> Result<Arc<CalcitTypeAnnotation>, String> {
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

fn definition_type_query_target(target: &str) -> Option<(&str, &str)> {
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

pub(super) fn is_trait_definition_entry(entry: &snapshot::CodeEntry) -> bool {
  if matches!(
    entry.schema.as_ref(),
    CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::TraitDef)
  ) {
    return true;
  }
  code_has_definition_head(&entry.code, &["deftrait", "defexternal", "&trait:new"])
}

pub(super) fn is_type_alias_definition_entry(entry: &snapshot::CodeEntry) -> bool {
  code_has_definition_head(&entry.code, &["deftype"])
}

pub(super) fn is_nominal_or_alias_type_entry(entry: &snapshot::CodeEntry) -> bool {
  is_nominal_type_definition_entry(entry) || is_trait_definition_entry(entry) || is_type_alias_definition_entry(entry)
}

fn is_bare_type_identifier(trimmed: &str) -> bool {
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

pub(super) fn resolve_definition_type_query(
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

pub(super) fn resolve_type_query_target(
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

fn format_shape_member_type(annotation: &CalcitTypeAnnotation) -> String {
  format_type_query_annotation(annotation).unwrap_or_else(|_| annotation.describe())
}

fn applied_type_args(annotation: &CalcitTypeAnnotation) -> &[Arc<CalcitTypeAnnotation>] {
  match annotation {
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      args.as_slice()
    }
    _ => &[],
  }
}

fn substitute_shape_type(
  annotation: &Arc<CalcitTypeAnnotation>,
  generics: &[Arc<str>],
  args: &[Arc<CalcitTypeAnnotation>],
) -> Arc<CalcitTypeAnnotation> {
  if generics.is_empty() || args.is_empty() || generics.len() != args.len() {
    return annotation.clone();
  }
  let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = generics.iter().cloned().zip(args.iter().cloned()).collect();
  annotation.substitute_type_vars(&bindings)
}

fn extract_type_shape(annotation: &CalcitTypeAnnotation) -> Option<TypeShape> {
  let args = applied_type_args(annotation);

  if let Some(struct_def) = annotation.resolve_to_struct() {
    let generics = if args.is_empty() {
      struct_def.generics.iter().map(|g| g.to_string()).collect()
    } else {
      vec![]
    };
    let fields = struct_def
      .declaration_fields()
      .iter()
      .filter_map(|field_tag| {
        let idx = struct_def.index_of(field_tag.ref_str())?;
        let field_type = struct_def.field_types.get(idx)?;
        let instantiated = substitute_shape_type(field_type, struct_def.generics.as_slice(), args);
        Some(StructFieldShape {
          name: format!(":{}", field_tag.ref_str()),
          r#type: format_shape_member_type(instantiated.as_ref()),
        })
      })
      .collect();
    return Some(TypeShape::Struct { generics, fields });
  }

  if let Some(enum_def) = annotation.resolve_to_enum() {
    let generics = if args.is_empty() {
      enum_def.generics().iter().map(|g| g.to_string()).collect()
    } else {
      vec![]
    };
    let variants = enum_def
      .variants_in_declaration_order()
      .into_iter()
      .map(|variant| {
        let payload_types = variant
          .payload_types()
          .iter()
          .map(|payload| {
            let instantiated = substitute_shape_type(payload, enum_def.generics(), args);
            format_shape_member_type(instantiated.as_ref())
          })
          .collect();
        EnumVariantShape {
          tag: format!(":{}", variant.tag.ref_str()),
          payload_types,
        }
      })
      .collect();
    return Some(TypeShape::Enum { generics, variants });
  }

  let union_def = match annotation {
    CalcitTypeAnnotation::Union(u) => Some(u.clone()),
    _ => annotation.resolve_to_union(),
  };
  if let Some(union_def) = union_def {
    let members = union_def
      .members()
      .into_iter()
      .map(|member| format_shape_member_type(member.as_ref()))
      .collect();
    return Some(TypeShape::Union { members });
  }

  None
}

fn target_trait_def(annotation: &CalcitTypeAnnotation) -> Option<&Arc<calcit_core::calcit::CalcitTrait>> {
  match annotation {
    CalcitTypeAnnotation::DynTrait(trait_def) => Some(trait_def),
    CalcitTypeAnnotation::TraitSet(traits) => traits.first(),
    _ => None,
  }
}

fn type_query_kind(annotation: &CalcitTypeAnnotation, shape: Option<&TypeShape>) -> Option<&'static str> {
  if target_trait_def(annotation).is_some() {
    return Some("trait");
  }
  if let Some(shape) = shape {
    return Some(match shape {
      TypeShape::Struct { .. } => "struct",
      TypeShape::Enum { .. } => "enum",
      TypeShape::Union { .. } => "union",
    });
  }
  match annotation {
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::JsObject | CalcitTypeAnnotation::OpenFamily(_) => None,
    _ => Some("builtin"),
  }
}

pub(super) fn is_nominal_type_definition_entry(entry: &snapshot::CodeEntry) -> bool {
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
      "&struct-def:new",
      "&enum-def:new",
      "&union-def:new",
      "impl-traits",
    ],
  )
}

fn find_trait_implementors(snapshot: &snapshot::Snapshot, target_trait: &calcit_core::calcit::CalcitTrait) -> Vec<String> {
  use calcit_core::calcit::DYNAMIC_TYPE;

  let target_label = target_trait.origin_label();
  let mut implementors = BTreeSet::new();

  let builtin_candidates: [(&str, CalcitTypeAnnotation); 17] = [
    ("Any", CalcitTypeAnnotation::Any),
    ("Bool", CalcitTypeAnnotation::Bool),
    ("BufList", CalcitTypeAnnotation::BufList(DYNAMIC_TYPE.clone())),
    ("Buffer", CalcitTypeAnnotation::Buffer),
    ("CirruQuote", CalcitTypeAnnotation::CirruQuote),
    ("Fn", CalcitTypeAnnotation::DynFn),
    ("List", CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone())),
    ("Map", CalcitTypeAnnotation::Map(DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone())),
    ("Nil", CalcitTypeAnnotation::Nil),
    ("Number", CalcitTypeAnnotation::Number),
    ("Ref", CalcitTypeAnnotation::from_tag_name("Ref")),
    ("Set", CalcitTypeAnnotation::Set(DYNAMIC_TYPE.clone())),
    ("String", CalcitTypeAnnotation::String),
    ("Symbol", CalcitTypeAnnotation::Symbol),
    ("Tag", CalcitTypeAnnotation::Tag),
    ("Tuple", CalcitTypeAnnotation::Tuple(Arc::new(vec![DYNAMIC_TYPE.clone()]))),
    ("Unit", CalcitTypeAnnotation::Unit),
  ];

  for (name, ty) in &builtin_candidates {
    if runner::preprocess::static_implemented_traits(ty)
      .is_some_and(|traits| traits.iter().any(|trait_name| trait_name == &target_label))
    {
      implementors.insert((*name).to_owned());
    }
  }

  for (namespace, file) in &snapshot.files {
    if namespace == "calcit.$meta" {
      continue;
    }
    for (def_name, entry) in &file.defs {
      if def_name.starts_with('&') || !is_nominal_type_definition_entry(entry) {
        continue;
      }
      let qualified = format!("{namespace}/{def_name}");
      let type_ref = CalcitTypeAnnotation::TypeRef(Arc::from(qualified.as_str()), Arc::new(vec![]));
      if runner::preprocess::static_implemented_traits(&type_ref)
        .is_some_and(|traits| traits.iter().any(|trait_name| trait_name == &target_label))
      {
        implementors.insert(qualified);
      }
    }
  }

  implementors.into_iter().collect()
}

fn core_entry_is_trait(core: &snapshot::Snapshot, def_name: &str) -> bool {
  core
    .files
    .get(calcit_core::calcit::CORE_NS)
    .and_then(|file| file.defs.get(def_name))
    .is_some_and(is_trait_definition_entry)
}

fn core_entry_is_nominal_or_alias(core: &snapshot::Snapshot, def_name: &str) -> bool {
  core
    .files
    .get(calcit_core::calcit::CORE_NS)
    .and_then(|file| file.defs.get(def_name))
    .is_some_and(is_nominal_or_alias_type_entry)
}

fn type_expr_needs_project_snapshot(core: &snapshot::Snapshot, trimmed: &str) -> bool {
  for raw_token in trimmed.split_whitespace() {
    let token = raw_token.trim_matches(|c| matches!(c, '(' | ')' | '[' | ']'));
    let token = token.trim_start_matches('\'');
    if token.is_empty() || token.starts_with(':') || token.starts_with('$') {
      continue;
    }
    if let Some((ns, _)) = token.split_once('/') {
      if !is_core_namespace(ns) {
        return true;
      }
      continue;
    }
    if token.starts_with(|c: char| c.is_ascii_uppercase())
      && CalcitTypeAnnotation::canonical_type_symbol_name(token).is_none()
      && !core_entry_is_nominal_or_alias(core, token)
    {
      return true;
    }
  }
  false
}

fn load_snapshot_for_type_query(
  input_path: &str,
  target: &str,
  entry: Option<&str>,
) -> Result<Cow<'static, snapshot::Snapshot>, String> {
  let core = core_snapshot()?;
  match definition_type_query_target(target) {
    Some((namespace, def_name)) if is_core_namespace(namespace) => {
      if core_entry_is_trait(core, def_name) && Path::new(input_path).exists() {
        load_snapshot_with_entry(input_path, entry).map(Cow::Owned)
      } else {
        Ok(Cow::Borrowed(core))
      }
    }
    Some(_) => load_snapshot_with_entry(input_path, entry).map(Cow::Owned),
    None => {
      let trimmed = target.trim();
      let needs_project_snapshot = if !trimmed.chars().any(char::is_whitespace) {
        if parse_type_annotation_query(trimmed).is_ok() {
          false
        } else if is_bare_type_identifier(trimmed) {
          core_entry_is_trait(core, trimmed) || !core_entry_is_nominal_or_alias(core, trimmed)
        } else {
          false
        }
      } else {
        type_expr_needs_project_snapshot(core, trimmed)
      };
      if needs_project_snapshot && Path::new(input_path).exists() {
        load_snapshot_with_entry(input_path, entry).map(Cow::Owned)
      } else {
        Ok(Cow::Borrowed(core))
      }
    }
  }
}

fn format_compact_method_signature(method: &ContextMethod) -> String {
  let mut sig = String::new();
  if !method.generics.is_empty() {
    let generics = method.generics.iter().map(|name| format!("'{name}")).collect::<Vec<_>>();
    let _ = write!(&mut sig, "for<{}> ", generics.join(", "));
  }
  if let (Some(args), Some(result)) = (&method.parameter_types, &method.return_type) {
    let mut parameters = args.clone();
    if let Some(rest) = &method.rest_type {
      parameters.push(format!("...{rest}"));
    }
    let _ = write!(&mut sig, "({}) -> {result}", parameters.join(", "));
  } else {
    sig.push('-');
  }
  sig
}

fn render_compact_type_query_methods(methods: &[ContextMethod]) -> String {
  let mut out = String::new();
  let _ = writeln!(&mut out, "Count: {}\n", methods.len());
  let _ = writeln!(&mut out, "| Method | Signature | Status | Origin |");
  let _ = writeln!(&mut out, "| --- | --- | --- | --- |");
  for method in methods {
    let sig = format_compact_method_signature(method);
    let _ = writeln!(
      &mut out,
      "| `{}` | `{}` | {} | `{}` |",
      method.name, sig, method.status, method.origin
    );
  }
  out
}

pub(super) fn handle_type(input_path: &str, opts: &QueryTypeCommand, entry: Option<&str>) -> Result<(), String> {
  let format = parse_query_render_format(&opts.format)?;
  let snapshot = load_snapshot_for_type_query(input_path, &opts.target, entry)?;
  prepare_program_for_type_query(&snapshot)?;
  let (annotation, source) = resolve_type_query_target(&snapshot, &opts.target)?;
  let rendered_type = format_type_query_annotation(annotation.as_ref())?;
  let shape = extract_type_shape(annotation.as_ref());
  let trait_def = target_trait_def(annotation.as_ref());
  let kind = type_query_kind(annotation.as_ref(), shape.as_ref());
  let traits = if trait_def.is_none() {
    runner::preprocess::static_implemented_traits(annotation.as_ref())
  } else {
    None
  };
  let requires = trait_def.and_then(|t| {
    if t.requires.is_empty() {
      None
    } else {
      let mut parents: Vec<String> = t.requires.iter().map(|parent| parent.origin_label()).collect();
      parents.sort();
      parents.dedup();
      Some(parents)
    }
  });
  let implementors = trait_def.map(|t| find_trait_implementors(&snapshot, t.as_ref()));

  let mut raw_methods = runner::preprocess::static_method_contracts(annotation.as_ref()).map(|items| {
    items
      .into_iter()
      .map(|(method, contract)| context_method(method, contract))
      .collect::<Vec<_>>()
  });
  if let Some(filter) = opts.filter.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
    let needle = filter.to_ascii_lowercase();
    if let Some(methods) = raw_methods.as_mut() {
      methods.retain(|method| method.name.to_ascii_lowercase().contains(&needle));
    }
  }

  let method_fingerprint = method_contract_fingerprint(&raw_methods)?;
  let source_revision = definition_type_query_target(&opts.target)
    .and_then(|(namespace, definition)| snapshot.files.get(namespace).and_then(|file| file.defs.get(definition)))
    .map(snapshot::definition_revision)
    .transpose()?
    .unwrap_or_default();
  let revision = semantic_revision(&[&rendered_type, &method_fingerprint, &source_revision]);

  let structured_methods = raw_methods.as_ref().map(|items| {
    items
      .iter()
      .cloned()
      .map(|method| {
        if opts.compact {
          TypeQueryMethod::Compact(CompactTypeMethod::from(method))
        } else {
          TypeQueryMethod::Full(method)
        }
      })
      .collect::<Vec<_>>()
  });

  let data = TypeQueryData {
    target: opts.target.clone(),
    canonical_type: rendered_type,
    resolved_from: source,
    kind,
    traits,
    shape,
    requires,
    implementors,
    methods: structured_methods,
  };
  let diagnostics = vec![];

  if format != QueryRenderFormat::Human {
    let envelope = SemanticQueryEnvelope {
      schema_version: 1,
      command: "query.type",
      revision,
      data,
      diagnostics,
      next: vec![],
    };
    return emit_query_structured(&envelope, format, "type query result");
  }

  if let Some(kind) = data.kind {
    println!(
      "# Type\n\n- Resolved from: `{}`\n- Kind: `{kind}`\n- Revision: `{revision}`\n",
      data.resolved_from
    );
  } else {
    println!("# Type\n\n- Resolved from: `{}`\n- Revision: `{revision}`\n", data.resolved_from);
  }
  print!("{}", markdown_fenced_block("cirru", &data.canonical_type));

  if let Some(shape) = &data.shape {
    println!("\n## Shape\n");
    match shape {
      TypeShape::Struct { generics, fields } => {
        if !generics.is_empty() {
          println!("- Generics: `{}`", generics.join(", "));
        }
        for field in fields {
          println!("- `{}`: `{}`", field.name, field.r#type);
        }
      }
      TypeShape::Enum { generics, variants } => {
        if !generics.is_empty() {
          println!("- Generics: `{}`", generics.join(", "));
        }
        for variant in variants {
          if variant.payload_types.is_empty() {
            println!("- `{}`", variant.tag);
          } else {
            println!("- `{}`: `({})`", variant.tag, variant.payload_types.join(", "));
          }
        }
      }
      TypeShape::Union { members } => {
        for member in members {
          println!("- `{member}`");
        }
      }
    }
  }

  if let Some(traits) = &data.traits
    && !traits.is_empty()
  {
    println!("\n## Traits\n");
    if opts.compact {
      println!("{}", traits.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", "));
    } else {
      for trait_name in traits {
        println!("- `{trait_name}`");
      }
    }
  }

  if let Some(requires) = &data.requires
    && !requires.is_empty()
  {
    println!("\n## Requires\n");
    for parent in requires {
      println!("- `{parent}`");
    }
  }

  if let Some(implementors) = &data.implementors {
    println!("\n## Implementors\n");
    if implementors.is_empty() {
      println!("_No static implementors found._");
    } else if opts.compact {
      println!("{}", implementors.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", "));
    } else {
      for imp in implementors {
        println!("- `{imp}`");
      }
    }
  }

  println!("\n## Methods\n");
  if !opts.compact {
    println!(
      "Call a method on a typed receiver. Each entry shows its origin, proof status and available type contract. A definition path is its implementation reference, not a second recommended call form. `open` or `ambiguous` does not prove a typed call; use `query def` for constructors and `docs read api-roles.md` for API roles.\n"
    );
  }
  match raw_methods {
    Some(methods) if methods.is_empty() => {
      if opts.filter.as_deref().is_some_and(|f| !f.trim().is_empty()) {
        println!("_No methods matched the filter._");
      } else {
        println!("_No methods registered for this type._");
      }
    }
    Some(methods) => {
      if opts.compact {
        print!("{}", render_compact_type_query_methods(&methods));
      } else {
        print!("{}", render_type_query_methods(&methods));
      }
    }
    None => {
      println!("_This type has no statically resolvable method metadata._");
    }
  }

  Ok(())
}

pub(super) fn parse_type_at_path(raw: &str) -> Result<Vec<usize>, String> {
  let path = raw.strip_prefix("code").unwrap_or(raw);
  parse_path(path)
}

pub(super) fn semantic_code_path(path: &[usize]) -> String {
  if path.is_empty() {
    "code".to_owned()
  } else {
    format!("code@{}", path.iter().map(usize::to_string).collect::<Vec<_>>().join("."))
  }
}

pub fn format_cirru_expression(node: &Cirru) -> String {
  match node {
    Cirru::Leaf(value) => cirru_parser::generate_leaf(value),
    Cirru::List(_) => cirru_parser::format(std::slice::from_ref(node), true.into())
      .map(|text| text.trim().to_owned())
      .unwrap_or_else(|_| format!("{node:?}")),
  }
}

fn calcit_direct_source_path(node: &Calcit, namespace: &str, definition: &str) -> Option<Vec<usize>> {
  let location = node.get_location()?;
  if location.ns.as_ref() != namespace || location.def.as_ref() != definition {
    return None;
  }
  Some(location.coord.iter().map(|idx| *idx as usize).collect())
}

/// Recover the source path represented by a preprocessed expression. Imports, procs and literals
/// do not carry locations, so list paths are derived from the nearest direct child that does.
/// Reader shorthand such as `'T` or `@x` expands one leaf into a two-item list whose located
/// child keeps the leaf's own coordinate, so that list takes the coordinate unchanged.
pub(super) fn calcit_expression_source_path(node: &Calcit, source: &Cirru, namespace: &str, definition: &str) -> Option<Vec<usize>> {
  if let Some(path) = calcit_direct_source_path(node, namespace, definition) {
    return Some(path);
  }
  let Calcit::List(items) = node else {
    return None;
  };
  for (index, child) in items.iter().enumerate() {
    if let Some(mut child_path) = calcit_expression_source_path(child, source, namespace, definition) {
      let reader_expansion = items.len() == 2
        && index == 1
        && calcit_direct_source_path(child, namespace, definition).is_some()
        && source_leaf_expands_to_list(source, &child_path, namespace, definition);
      if !reader_expansion {
        child_path.pop();
      }
      return Some(child_path);
    }
  }
  None
}

fn source_leaf_expands_to_list(source: &Cirru, path: &[usize], namespace: &str, definition: &str) -> bool {
  matches!(navigate_to_path(source, path), Ok(leaf @ Cirru::Leaf(_))
    if matches!(code_to_calcit(&leaf, namespace, definition, vec![]), Ok(Calcit::List(_))))
}

pub(crate) fn find_preprocessed_node_at_path<'a>(
  node: &'a Calcit,
  source: &Cirru,
  namespace: &str,
  definition: &str,
  target_path: &[usize],
  target_is_list: bool,
) -> Option<&'a Calcit> {
  let shape_matches = matches!(node, Calcit::List(_)) == target_is_list;
  if shape_matches
    && calcit_expression_source_path(node, source, namespace, definition)
      .as_deref()
      .is_some_and(|path| path == target_path)
  {
    return Some(node);
  }

  if let Calcit::List(items) = node {
    for child in items.iter() {
      if let Some(found) = find_preprocessed_node_at_path(child, source, namespace, definition, target_path, target_is_list) {
        return Some(found);
      }
    }
  }
  None
}

#[derive(Debug, Clone)]
struct StaticCallableSignature {
  arg_types: Vec<Arc<CalcitTypeAnnotation>>,
  rest_type: Option<Arc<CalcitTypeAnnotation>>,
}

impl StaticCallableSignature {
  fn from_fn_annotation(annotation: &CalcitFnTypeAnnotation) -> Self {
    Self {
      arg_types: annotation.arg_types.clone(),
      rest_type: annotation.rest_type.clone(),
    }
  }

  fn expected_arg(&self, index: usize) -> Option<Arc<CalcitTypeAnnotation>> {
    if let Some(value) = self.arg_types.get(index) {
      return match value.as_ref() {
        CalcitTypeAnnotation::Variadic(inner) => Some(inner.clone()),
        _ => Some(value.clone()),
      };
    }
    self.rest_type.clone().or_else(|| {
      self.arg_types.last().and_then(|value| match value.as_ref() {
        CalcitTypeAnnotation::Variadic(inner) => Some(inner.clone()),
        _ => None,
      })
    })
  }
}

fn callable_signature_from_head(head: &Calcit) -> Option<StaticCallableSignature> {
  match head {
    Calcit::Proc(proc) => {
      let signature = proc.get_type_signature()?;
      Some(StaticCallableSignature {
        arg_types: signature.arg_types.clone(),
        rest_type: None,
      })
    }
    Calcit::Fn { info, .. } => Some(StaticCallableSignature {
      arg_types: info.arg_types.clone(),
      rest_type: info.rest_type.clone(),
    }),
    Calcit::Local(local) => local
      .type_info
      .resolve_to_fn()
      .map(|annotation| StaticCallableSignature::from_fn_annotation(annotation.as_ref())),
    Calcit::Import(import) => program::lookup_def_schema(&import.ns, &import.def)
      .resolve_to_fn()
      .map(|annotation| StaticCallableSignature::from_fn_annotation(annotation.as_ref())),
    Calcit::Symbol { sym, info, .. } => program::lookup_def_schema(&info.at_ns, sym)
      .resolve_to_fn()
      .map(|annotation| StaticCallableSignature::from_fn_annotation(annotation.as_ref())),
    _ => None,
  }
}

/// Infer the type required by the target's parent context and describe the
/// source of that expectation for diagnostics.
pub(super) fn expected_type_at_path(
  entry: &snapshot::CodeEntry,
  processed_root: Option<&Calcit>,
  namespace: &str,
  definition: &str,
  target_path: &[usize],
) -> Option<(Arc<CalcitTypeAnnotation>, String)> {
  let (&target_index, parent_path) = target_path.split_last()?;
  let parent_node = navigate_to_path(&entry.code, parent_path).ok()?;
  let Cirru::List(parent_items) = parent_node else {
    return None;
  };
  let head_name = parent_items.first().and_then(|head| match head {
    Cirru::Leaf(name) => Some(name.as_ref()),
    Cirru::List(_) => None,
  });

  if parent_path.is_empty()
    && matches!(head_name, Some("defn" | "fn"))
    && target_index == parent_items.len().saturating_sub(1)
    && let CalcitTypeAnnotation::Fn(annotation) = entry.schema.as_ref()
  {
    return Some((annotation.return_type.clone(), "definition return schema".to_owned()));
  }
  if matches!(head_name, Some("if" | "&if")) && target_index == 1 {
    return Some((Arc::new(CalcitTypeAnnotation::Bool), "if condition".to_owned()));
  }
  if matches!(head_name, Some("if" | "&if")) && matches!(target_index, 2 | 3) {
    return expected_type_at_path(entry, processed_root, namespace, definition, parent_path)
      .map(|(expected, source)| (expected, format!("if branch inherited from {source}")));
  }

  let processed_parent = processed_root.and_then(|root| {
    find_preprocessed_node_at_path(root, &entry.code, namespace, definition, parent_path, true).and_then(|node| match node {
      Calcit::List(items) => Some(items),
      _ => None,
    })
  })?;

  if matches!(
    processed_parent.first(),
    Some(Calcit::Syntax(calcit_core::CalcitSyntax::AssertType, _))
  ) && target_index == 1
    && let Some(type_form) = processed_parent.get(2)
  {
    return Some((
      CalcitTypeAnnotation::parse_type_annotation_form(type_form),
      "assert-type annotation".to_owned(),
    ));
  }

  let signature = callable_signature_from_head(processed_parent.first()?)?;
  let arg_index = target_index.checked_sub(1)?;
  signature
    .expected_arg(arg_index)
    .map(|expected| (expected, "callable parameter".to_owned()))
}

/// Prefer processed static evidence. Unresolved source symbols cannot borrow
/// a same-named global schema.
pub(crate) fn infer_type_at_target(source: &Calcit, processed: Option<&Calcit>) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Calcit::Symbol { .. } = source {
    // A source symbol has no lexical resolution. A same-named definition is
    // not evidence when preprocessing failed or could not correlate the node.
    return processed
      .filter(|node| !matches!(node, Calcit::Symbol { .. }))
      .and_then(runner::preprocess::infer_static_type_from_expr);
  }
  processed
    .and_then(runner::preprocess::infer_static_type_from_expr)
    .or_else(|| runner::preprocess::infer_static_type_from_expr(source))
}

/// Reuse type-at's lexical evidence for a read-only source inventory. A lowered
/// child is not evidence for a source call; calls need a unique compiler trace.
pub fn source_expression_type_at(
  root: &Cirru,
  source: &Cirru,
  namespace: &str,
  definition: &str,
  path: &[usize],
  evidence: &[runner::preprocess::SourceExpressionEvidence],
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(expression) = runner::preprocess::unique_source_expression_at_path(evidence, namespace, definition, path) {
    return expression.inferred_type.clone();
  }
  if matches!(source, Cirru::List(_)) {
    return None;
  }
  let source = code_to_calcit(
    source,
    namespace,
    definition,
    path.iter().map(|index| u16::try_from(*index)).collect::<Result<Vec<_>, _>>().ok()?,
  )
  .ok()?;
  if matches!(source, Calcit::List(_)) {
    return None;
  }
  let compiled = program::lookup_compiled_def(namespace, definition);
  let processed = compiled
    .as_ref()
    .and_then(|compiled| find_preprocessed_node_at_path(&compiled.preprocessed_code, root, namespace, definition, path, false));
  infer_type_at_target(&source, processed)
}

fn type_at_evidence(node: &Calcit, path: &str, used_preprocessed: bool) -> TypeAtEvidence {
  let kind = match node {
    Calcit::Number(_) | Calcit::Str(_) | Calcit::Bool(_) | Calcit::Nil | Calcit::Tag(_) => "literal",
    Calcit::Local(_) => "local-binding",
    Calcit::Import(_) | Calcit::Symbol { .. } => "definition-schema",
    Calcit::Proc(_) => "proc-signature",
    Calcit::Fn { .. } => "function-schema",
    Calcit::List(items) => match items.first() {
      Some(Calcit::Proc(calcit_core::CalcitProc::List | calcit_core::CalcitProc::Set | calcit_core::CalcitProc::NativeMap)) => {
        "collection-literal"
      }
      Some(Calcit::Proc(_)) => "proc-return",
      Some(Calcit::Import(_) | Calcit::Symbol { .. }) => "definition-return",
      Some(Calcit::Local(_)) => "local-function-return",
      Some(Calcit::Method(_, _)) => "method-dispatch",
      Some(Calcit::Syntax(_, _)) => "syntax-rule",
      _ => "expression-synthesis",
    },
    _ => "value-shape",
  };
  TypeAtEvidence {
    kind: kind.to_owned(),
    detail: if used_preprocessed {
      "inferred from preprocessed code and lexical type metadata".to_owned()
    } else {
      "inferred from the selected source subtree; lexical bindings were unavailable".to_owned()
    },
    path: Some(path.to_owned()),
  }
}

/// Find the definition the compiler resolved for one source symbol. Lexically
/// bound names never produce a resolved usage, and a source leaf that a macro
/// resolved to different definitions stays unresolved.
fn type_at_definition_reference_cached(
  namespace: &str,
  definition: &str,
  path: &[usize],
  cached_usages: &mut Option<Vec<runner::preprocess::ResolvedSourceUsage>>,
) -> Option<runner::preprocess::ResolvedSourceUsage> {
  let usages = cached_usages.get_or_insert_with(|| {
    runner::preprocess::trace_definition_source_usages(namespace, definition, &RefCell::new(vec![]), &CallStackList::default())
      .unwrap_or_default()
  });
  let mut matching = usages.iter().filter(|usage| {
    usage.location.as_ref().is_some_and(|location| {
      location.ns.as_ref() == namespace
        && location.def.as_ref() == definition
        && location.coord.iter().map(|index| usize::from(*index)).eq(path.iter().copied())
    })
  });
  let selected = matching.next()?;
  matching
    .all(|usage| usage.target_ns == selected.target_ns && usage.target_def == selected.target_def)
    .then(|| selected.clone())
}

fn type_at_definition_reference_evidence(reference: &runner::preprocess::ResolvedSourceUsage, path: &str) -> TypeAtEvidence {
  let macro_origin = if reference.macro_origin.is_empty() {
    String::new()
  } else {
    format!(" inside the expansion of {}", reference.macro_origin.join(" -> "))
  };
  TypeAtEvidence {
    kind: "definition-schema".to_owned(),
    detail: format!(
      "declared contract of `{}/{}`, which the compiler resolved at this source path{macro_origin}; it describes the definition, not a call-site instantiation proof",
      reference.target_ns, reference.target_def
    ),
    path: Some(path.to_owned()),
  }
}

fn type_at_call_head(node: &Calcit) -> Option<&Calcit> {
  match node {
    Calcit::List(items) => match (items.first(), items.get(1)) {
      (Some(head @ Calcit::Method(..)), _) => Some(head),
      (_, Some(head @ Calcit::Method(..))) => Some(head),
      (head, _) => head,
    },
    _ => None,
  }
}

fn type_at_head_label(head: &Calcit) -> Option<String> {
  match head {
    Calcit::Proc(proc) => Some(proc.to_string()),
    Calcit::Import(import) => Some(format!("{}/{}", import.ns, import.def)),
    Calcit::Symbol { sym, .. } | Calcit::Local(calcit_core::calcit::CalcitLocal { sym, .. }) => Some(sym.to_string()),
    Calcit::Method(..) => Some(head.turn_string()),
    Calcit::Tag(tag) => Some(format!(":{tag}")),
    Calcit::Syntax(syntax, _) => Some(syntax.to_string()),
    Calcit::StructDef(definition) => Some(definition.name.to_string()),
    Calcit::EnumDef(definition) => Some(definition.name().to_string()),
    Calcit::Fn { info, .. } => Some(info.name.to_string()),
    Calcit::Registered(name) => Some(name.to_string()),
    _ => None,
  }
}

fn type_at_source_method(node: &Calcit) -> Option<String> {
  let Calcit::List(items) = node else {
    return None;
  };
  items.iter().take(2).find_map(|item| match item {
    Calcit::Method(name, calcit_core::calcit::MethodKind::Invoke(_)) => Some(format!(".{name}")),
    _ => None,
  })
}

fn is_typed_collection_target(head: &Calcit) -> bool {
  match head {
    Calcit::Proc(proc) => {
      let name = proc.as_ref();
      name.starts_with("&list:")
        || name.starts_with("&map:")
        || name.starts_with("&set:")
        || name.starts_with("&str:")
        || name.starts_with("&enum:")
    }
    Calcit::Import(import) if import.ns.as_ref() == calcit_core::calcit::CORE_NS => {
      let name = import.def.as_ref();
      name.starts_with("&list:") || name.starts_with("&map:") || name.starts_with("&set:")
    }
    _ => false,
  }
}

pub(super) fn type_at_lowering(source: &Calcit, processed: Option<&Calcit>) -> TypeAtLowering {
  let source_head = type_at_call_head(source).and_then(type_at_head_label);
  let Some(processed) = processed else {
    return TypeAtLowering {
      status: "unavailable",
      kind: "preprocess-unavailable",
      source_head,
      lowered_head: None,
      detail: "No source-correlated preprocessed node was produced; inspect diagnostics before relying on runtime dispatch.".to_owned(),
    };
  };
  let processed_head = type_at_call_head(processed);
  let lowered_head = processed_head.and_then(type_at_head_label);
  let source_method = type_at_source_method(source);

  let (status, kind, detail) = match processed_head {
    Some(Calcit::Proc(calcit_core::CalcitProc::NativeStructNth)) => (
      "specialized",
      "nominal-struct-field",
      "The typed Struct field access was validated and lowered to indexed field access.",
    ),
    Some(Calcit::Proc(calcit_core::CalcitProc::NativeStructGet)) => (
      "specialized",
      "struct-field",
      "The Struct field access was lowered to the core Struct primitive; indexed access needs a resolved nominal field layout.",
    ),
    Some(Calcit::Proc(calcit_core::CalcitProc::NativeStruct)) => (
      "specialized",
      "nominal-struct-constructor",
      "The Struct constructor was checked against its nominal definition and lowered to the core constructor primitive.",
    ),
    Some(Calcit::Proc(calcit_core::CalcitProc::NativeNamedEnumNew)) => (
      "specialized",
      "nominal-enum-constructor",
      "The Enum variant and payload were checked against the nominal definition and lowered to the core constructor primitive.",
    ),
    Some(Calcit::Proc(calcit_core::CalcitProc::NativeEnum)) => (
      "specialized",
      "anonymous-enum-constructor",
      "The anonymous Enum constructor was lowered to the core constructor primitive.",
    ),
    Some(head) if is_typed_collection_target(head) && source_head != lowered_head => (
      "specialized",
      "typed-polymorphic-call",
      "Static receiver type selected a collection-specific primitive or core implementation, removing generic runtime dispatch.",
    ),
    Some(Calcit::Method(
      _,
      calcit_core::calcit::MethodKind::ExternalAccess(_)
      | calcit_core::calcit::MethodKind::ExternalGet(_)
      | calcit_core::calcit::MethodKind::ExternalSet(_)
      | calcit_core::calcit::MethodKind::ExternalInvoke(_),
    )) => (
      "specialized",
      "typed-external-operation",
      "Static external-object type selected a backend-native property or method operation.",
    ),
    Some(Calcit::Method(_, calcit_core::calcit::MethodKind::Invoke(receiver)))
      if matches!(receiver.as_ref(), CalcitTypeAnnotation::Dynamic) =>
    {
      (
        "dynamic",
        "dynamic-method-dispatch",
        "The receiver type is still Dynamic, so the method cannot be lowered to a direct callable.",
      )
    }
    Some(Calcit::Method(_, calcit_core::calcit::MethodKind::Invoke(_))) => (
      "dynamic",
      "typed-method-dispatch",
      "The receiver type is known, but this method remains on the explicit dispatch path because no stable direct callable was selected.",
    ),
    Some(_) if source_method.is_some() && source_head != lowered_head => (
      "specialized",
      "static-method-call",
      "The typed method was resolved during preprocessing and lowered to a direct callable.",
    ),
    Some(_) if source_head != lowered_head => (
      "resolved",
      "static-call-resolution",
      "Preprocessing resolved the callable head, but no type-directed specialization was identified.",
    ),
    Some(_) => (
      "unchanged",
      "core-expression",
      "The expression already uses its final callable shape; no additional type-directed lowering was needed.",
    ),
    None if source_method.is_some() => (
      "specialized",
      "static-method-call",
      "The typed method was resolved and folded into a non-call expression during preprocessing.",
    ),
    None => (
      "resolved",
      "preprocessed-value",
      "Preprocessing produced a value rather than a callable expression.",
    ),
  };

  TypeAtLowering {
    status,
    kind,
    source_head: source_method.or(source_head),
    lowered_head,
    detail: detail.to_owned(),
  }
}

fn collect_type_at_bindings(node: &Calcit, values: &mut BTreeMap<String, (Arc<CalcitTypeAnnotation>, Option<String>)>) {
  match node {
    Calcit::Local(local) => {
      let path = local
        .location
        .as_ref()
        .map(|coord| semantic_code_path(&coord.iter().map(|idx| *idx as usize).collect::<Vec<_>>()));
      let should_replace = values
        .get(local.sym.as_ref())
        .is_none_or(|(current, _)| matches!(current.as_ref(), CalcitTypeAnnotation::Dynamic));
      if should_replace {
        values.insert(local.sym.to_string(), (local.type_info.clone(), path));
      }
    }
    Calcit::List(items) => {
      for child in items.iter() {
        collect_type_at_bindings(child, values);
      }
    }
    _ => {}
  }
}

pub(super) fn format_type_at_bindings(processed_root: Option<&Calcit>, target: Option<&Calcit>) -> Result<Vec<TypeAtBinding>, String> {
  let mut values: BTreeMap<String, (Arc<CalcitTypeAnnotation>, Option<String>)> = BTreeMap::new();
  if let Some(Calcit::List(root_items)) = processed_root
    && let Some(Calcit::List(params)) = root_items.get(2)
  {
    collect_type_at_bindings(&Calcit::List(params.clone()), &mut values);
  }
  if let Some(target) = target {
    collect_type_at_bindings(target, &mut values);
  }

  values
    .into_iter()
    .map(|(name, (annotation, path))| {
      Ok(TypeAtBinding {
        name,
        r#type: format_type_query_annotation(annotation.as_ref())?,
        path,
      })
    })
    .collect()
}

pub fn type_at_confidence(annotation: Option<&CalcitTypeAnnotation>) -> &'static str {
  let Some(annotation) = annotation else {
    return "unknown";
  };
  if matches!(annotation, CalcitTypeAnnotation::Dynamic) {
    return "unknown";
  }
  let rendered = annotation.to_brief_string();
  if rendered.contains("dynamic")
    || matches!(
      annotation,
      CalcitTypeAnnotation::DynFn
        | CalcitTypeAnnotation::Union(_)
        | CalcitTypeAnnotation::TraitDef(_)
        | CalcitTypeAnnotation::ImplDef(_)
        | CalcitTypeAnnotation::OpenFamily(_)
    )
  {
    "partial"
  } else if annotation.contains_type_var() {
    "generic"
  } else {
    "exact"
  }
}

pub(super) fn warning_matches_type_at(warning: &LocatedWarning, namespace: &str, definition: &str, path: &[usize]) -> bool {
  let location = warning.location();
  if location.ns.as_ref() != namespace || location.def.as_ref() != definition {
    return false;
  }
  let warning_path = location.coord.iter().map(|idx| *idx as usize).collect::<Vec<_>>();
  warning_path.starts_with(path) || path.starts_with(&warning_path)
}

pub(super) fn warning_to_context_diagnostic(warning: &LocatedWarning) -> ContextDiagnostic {
  ContextDiagnostic {
    code: warning.code().unwrap_or("W_PREPROCESS").to_owned(),
    phase: "type-check",
    severity: "warning",
    message: warning.message().to_owned(),
    path: Some(semantic_code_path(
      &warning.location().coord.iter().map(|idx| *idx as usize).collect::<Vec<_>>(),
    )),
    intent: None,
    provenance: vec![],
  }
}

pub(super) fn type_at_expected_mismatch_diagnostic(
  actual: &CalcitTypeAnnotation,
  required: &CalcitTypeAnnotation,
  source: &str,
  path: &str,
) -> Option<ContextDiagnostic> {
  if actual.is_compatible_with(required) {
    return None;
  }
  Some(ContextDiagnostic {
    code: "W_TYPE_AT_UNRESOLVED".to_owned(),
    phase: "type-check",
    severity: "warning",
    message: format!(
      "Inferred type `{}` does not satisfy expected type `{}` from {source}",
      actual.to_brief_string(),
      required.to_brief_string()
    ),
    path: Some(path.to_owned()),
    intent: None,
    provenance: vec![],
  })
}

pub(super) fn render_type_at_human(envelope: &SemanticQueryEnvelope<TypeAtData>) -> String {
  let data = &envelope.data;
  let mut out = String::new();
  let _ = writeln!(&mut out, "# Type at `{}`\n", data.id);
  let _ = writeln!(&mut out, "- Path: `{}`", data.path);
  let _ = writeln!(&mut out, "- Revision: `{}`", envelope.revision);
  let _ = writeln!(
    &mut out,
    "- Inferred type: `{}`",
    data.inferred_type.as_deref().unwrap_or("unknown")
  );
  if let Some(expected) = &data.expected_type {
    let _ = writeln!(
      &mut out,
      "- Expected type: `{}` ({})",
      expected,
      data.expected_from.as_deref().unwrap_or("static context")
    );
  }
  let _ = writeln!(&mut out, "- Confidence: `{}`", data.confidence);
  if let Some(intent) = data.dynamic_intent {
    let _ = writeln!(&mut out, "- Dynamic intent: `{intent}`");
  }
  let _ = writeln!(&mut out, "\n## Expression\n");
  out.push_str(&markdown_fenced_block("cirru", &data.expression));
  let _ = writeln!(
    &mut out,
    "\n## Lowering\n\n- Status: `{}`\n- Kind: `{}`",
    data.lowering.status, data.lowering.kind
  );
  let source_head = data.lowering.source_head.as_deref().unwrap_or("value");
  let lowered_head = data.lowering.lowered_head.as_deref().unwrap_or("value");
  let _ = writeln!(&mut out, "- Heads: `{source_head}` → `{lowered_head}`\n\n{}", data.lowering.detail);
  let _ = writeln!(&mut out, "\n## Evidence\n");
  for evidence in &data.evidence {
    let _ = writeln!(&mut out, "- `{}`: {}", evidence.kind, evidence.detail);
  }
  let _ = writeln!(
    &mut out,
    "\n## Bindings\n\n{} referenced/top-level binding(s); not a complete scope dump.",
    data.bindings.len()
  );
  for binding in &data.bindings {
    let location = binding.path.as_deref().map(|path| format!(" @ {path}")).unwrap_or_default();
    let _ = writeln!(&mut out, "- `{}`: `{}`{}", binding.name, binding.r#type, location);
  }
  let _ = writeln!(&mut out, "\n## Static methods\n");
  match &data.static_methods {
    Some(methods) => {
      for method in methods {
        let _ = writeln!(&mut out, "{}", render_context_method(method));
      }
    }
    None => {
      let _ = writeln!(&mut out, "_Unknown._");
    }
  }
  let _ = writeln!(&mut out, "\n## Diagnostics\n\nCount: {}.", envelope.diagnostics.len());
  for diagnostic in &envelope.diagnostics {
    let location = diagnostic.path.as_deref().map(|path| format!(" @ {path}")).unwrap_or_default();
    let _ = writeln!(
      &mut out,
      "- **{}** `{}`{}: {}",
      diagnostic.severity, diagnostic.code, location, diagnostic.message
    );
  }
  if !envelope.next.is_empty() {
    let _ = writeln!(&mut out, "\n## Next\n");
    for command in &envelope.next {
      let _ = writeln!(&mut out, "- `{command}`");
    }
  }
  out
}

fn is_source_binding_local(entry_code: &Cirru, namespace: &str, definition: &str, local: &calcit_core::calcit::CalcitLocal) -> bool {
  if local.info.at_ns.as_ref() != namespace || local.info.at_def.as_ref() != definition {
    return false;
  }
  let Some(coord) = local.location.as_ref() else {
    return false;
  };
  let path = coord.iter().map(|idx| usize::from(*idx)).collect::<Vec<_>>();
  matches!(navigate_to_path(entry_code, &path), Ok(Cirru::Leaf(leaf)) if leaf.as_ref() == local.sym.as_ref())
}

fn is_let_binding_position(entry_code: &Cirru, coord: &[u16]) -> bool {
  if coord.len() < 2 {
    return false;
  }
  let path: Vec<usize> = coord.iter().map(|idx| usize::from(*idx)).collect();
  if *path.last().unwrap_or(&1) != 0 {
    return false;
  }
  let pair_parent = &path[..path.len() - 1];
  if let Some((_, grandparent)) = pair_parent.split_last()
    && let Ok(Cirru::List(items)) = navigate_to_path(entry_code, grandparent)
    && matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "&let" | "let"))
  {
    return true;
  }
  if pair_parent.len() >= 2
    && let Some((_, bindings_parent)) = pair_parent.split_last()
    && let Some((_, let_form)) = bindings_parent.split_last()
    && let Ok(Cirru::List(items)) = navigate_to_path(entry_code, let_form)
    && matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), "let" | "let-sugar"))
  {
    return true;
  }
  false
}

fn format_local_path(local: &calcit_core::calcit::CalcitLocal) -> Option<String> {
  local
    .location
    .as_ref()
    .map(|coord| semantic_code_path(&coord.iter().map(|idx| usize::from(*idx)).collect::<Vec<_>>()))
}

struct AllBindingsCollector<'a> {
  entry_code: &'a Cirru,
  namespace: &'a str,
  definition: &'a str,
  parameters: Vec<AllBindingsEntry>,
  locals: Vec<AllBindingsEntry>,
  narrowed: Vec<NarrowedBindingEntry>,
  seen_locals: std::collections::HashSet<(String, Option<String>)>,
  seen_narrowed: std::collections::HashSet<(String, String, Option<String>)>,
  scope: BTreeMap<String, String>,
}

impl<'a> AllBindingsCollector<'a> {
  fn new(entry_code: &'a Cirru, namespace: &'a str, definition: &'a str) -> Self {
    Self {
      entry_code,
      namespace,
      definition,
      parameters: Vec::new(),
      locals: Vec::new(),
      narrowed: Vec::new(),
      seen_locals: std::collections::HashSet::new(),
      seen_narrowed: std::collections::HashSet::new(),
      scope: BTreeMap::new(),
    }
  }

  fn record_local(&mut self, local: &calcit_core::calcit::CalcitLocal) -> Result<String, String> {
    let rendered = format_type_query_annotation(local.type_info.as_ref())?;
    let path = format_local_path(local);
    let key = (local.sym.to_string(), path.clone());
    if self.seen_locals.insert(key) {
      self.locals.push(AllBindingsEntry {
        name: local.sym.to_string(),
        r#type: rendered.clone(),
        path,
      });
    }
    Ok(rendered)
  }

  fn record_narrowed(&mut self, name: &str, narrowed_type: &str, from_type: &str, path: Option<String>) {
    let key = (name.to_owned(), narrowed_type.to_owned(), path.clone());
    if self.seen_narrowed.insert(key) {
      self.narrowed.push(NarrowedBindingEntry {
        name: name.to_owned(),
        r#type: narrowed_type.to_owned(),
        from_type: from_type.to_owned(),
        path,
      });
    }
  }

  fn walk(&mut self, node: &Calcit, is_root: bool) -> Result<(), String> {
    match node {
      Calcit::List(items) => {
        if let Some(Calcit::Syntax(
          calcit_core::CalcitSyntax::Defn
          | calcit_core::CalcitSyntax::Defmacro
          | calcit_core::CalcitSyntax::DefWasmExport
          | calcit_core::CalcitSyntax::DefWasmImport,
          _,
        )) = items.first()
        {
          let mut saved: Vec<(String, Option<String>)> = Vec::new();
          if let Some(Calcit::List(params)) = items.get(2) {
            for param in params.iter() {
              if let Calcit::Local(local) = param {
                let rendered = format_type_query_annotation(local.type_info.as_ref())?;
                let path = format_local_path(local);
                if is_root {
                  self.parameters.push(AllBindingsEntry {
                    name: local.sym.to_string(),
                    r#type: rendered.clone(),
                    path,
                  });
                } else if is_source_binding_local(self.entry_code, self.namespace, self.definition, local) {
                  let _ = self.record_local(local)?;
                }
                let prev = self.scope.insert(local.sym.to_string(), rendered);
                saved.push((local.sym.to_string(), prev));
              }
            }
          }
          for body_expr in items.iter().skip(3) {
            self.walk(body_expr, false)?;
          }
          for (name, prev) in saved.into_iter().rev() {
            match prev {
              Some(v) => {
                self.scope.insert(name, v);
              }
              None => {
                self.scope.remove(&name);
              }
            }
          }
          return Ok(());
        }

        if matches!(items.first(), Some(Calcit::Syntax(calcit_core::CalcitSyntax::CoreLet, _)))
          && let Some(Calcit::List(pair)) = items.get(1)
          && let Some(Calcit::Local(local)) = pair.first()
        {
          if let Some(init_expr) = pair.get(1) {
            self.walk(init_expr, false)?;
          }
          let is_narrowing_rebind = matches!(
            pair.get(1),
            Some(Calcit::Local(prev)) if prev.sym == local.sym
          );
          let rendered = format_type_query_annotation(local.type_info.as_ref())?;
          let mut saved_scope: Option<(String, Option<String>)> = None;
          let is_non_let_narrowing = !is_narrowing_rebind
            && self.scope.contains_key(local.sym.as_ref())
            && !local
              .location
              .as_ref()
              .is_some_and(|coord| is_let_binding_position(self.entry_code, coord));

          if is_narrowing_rebind || is_non_let_narrowing {
            if let Some(outer_type) = self.scope.get(local.sym.as_ref()).cloned()
              && outer_type != rendered
              && !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic)
            {
              self.record_narrowed(local.sym.as_ref(), &rendered, &outer_type, format_local_path(local));
              let prev = self.scope.insert(local.sym.to_string(), rendered);
              saved_scope = Some((local.sym.to_string(), prev));
            }
          } else if is_source_binding_local(self.entry_code, self.namespace, self.definition, local) {
            let _ = self.record_local(local)?;
            let prev = self.scope.insert(local.sym.to_string(), rendered);
            saved_scope = Some((local.sym.to_string(), prev));
          }

          for body_expr in items.iter().skip(2) {
            self.walk(body_expr, false)?;
          }

          if let Some((name, prev)) = saved_scope {
            match prev {
              Some(v) => {
                self.scope.insert(name, v);
              }
              None => {
                self.scope.remove(&name);
              }
            }
          }
          return Ok(());
        }

        for child in items.iter() {
          self.walk(child, false)?;
        }
      }
      Calcit::Local(local) => {
        if is_source_binding_local(self.entry_code, self.namespace, self.definition, local)
          && !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic)
          && let Some(outer_type) = self.scope.get(local.sym.as_ref()).cloned()
        {
          let rendered = format_type_query_annotation(local.type_info.as_ref())?;
          if rendered != outer_type {
            self.record_narrowed(local.sym.as_ref(), &rendered, &outer_type, format_local_path(local));
          }
        }
      }
      _ => {}
    }
    Ok(())
  }
}

fn infer_definition_return_type(
  entry: &snapshot::CodeEntry,
  processed_root: Option<&Calcit>,
) -> Result<(Option<String>, Option<String>), String> {
  let declared_return_type = if !snapshot::schema_annotation_is_missing(&entry.schema)
    && let CalcitTypeAnnotation::Fn(fn_annot) = entry.schema.as_ref()
  {
    Some(format_type_query_annotation(fn_annot.return_type.as_ref())?)
  } else {
    None
  };

  let inferred_annotation = processed_root.and_then(|root| match root {
    Calcit::List(items)
      if matches!(
        items.first(),
        Some(Calcit::Syntax(
          calcit_core::CalcitSyntax::Defn
            | calcit_core::CalcitSyntax::Defmacro
            | calcit_core::CalcitSyntax::DefWasmExport
            | calcit_core::CalcitSyntax::DefWasmImport,
          _,
        ))
      ) && items.len() >= 4 =>
    {
      items.iter().last().and_then(runner::preprocess::infer_static_type_from_expr)
    }
    other => runner::preprocess::infer_static_type_from_expr(other),
  });

  let inferred_rendered = inferred_annotation
    .as_ref()
    .map(|annotation| format_type_query_annotation(annotation.as_ref()))
    .transpose()?;
  let return_type = inferred_rendered.or_else(|| declared_return_type.clone());
  Ok((return_type, declared_return_type))
}

fn render_type_at_all_bindings_human(envelope: &SemanticQueryEnvelope<TypeAtAllBindingsData>) -> String {
  let data = &envelope.data;
  let mut out = String::new();
  let _ = writeln!(&mut out, "# All bindings for `{}`\n", data.id);
  let _ = writeln!(&mut out, "- Revision: `{}`", envelope.revision);
  match (&data.return_type, &data.declared_return_type) {
    (Some(inferred), Some(declared)) if inferred != declared => {
      let _ = writeln!(&mut out, "- Return type: `{inferred}` (declared: `{declared}`)");
    }
    (Some(inferred), _) => {
      let _ = writeln!(&mut out, "- Return type: `{inferred}`");
    }
    (None, Some(declared)) => {
      let _ = writeln!(&mut out, "- Return type: `unknown` (declared: `{declared}`)");
    }
    (None, None) => {
      let _ = writeln!(&mut out, "- Return type: `unknown`");
    }
  }

  let _ = writeln!(&mut out, "\n## Parameters\n");
  if data.parameters.is_empty() {
    let _ = writeln!(&mut out, "_None._");
  } else {
    for param in &data.parameters {
      let location = param.path.as_deref().map(|path| format!(" @ {path}")).unwrap_or_default();
      let _ = writeln!(&mut out, "- `{}`: `{}`{}", param.name, param.r#type, location);
    }
  }

  let _ = writeln!(&mut out, "\n## Locals\n");
  if data.locals.is_empty() {
    let _ = writeln!(&mut out, "_None._");
  } else {
    for local in &data.locals {
      let location = local.path.as_deref().map(|path| format!(" @ {path}")).unwrap_or_default();
      let _ = writeln!(&mut out, "- `{}`: `{}`{}", local.name, local.r#type, location);
    }
  }

  if !data.narrowed.is_empty() {
    let _ = writeln!(&mut out, "\n## Narrowed bindings\n");
    for item in &data.narrowed {
      let location = item.path.as_deref().map(|path| format!(" @ {path}")).unwrap_or_default();
      let _ = writeln!(&mut out, "- `{}`: `{}` → `{}`{}", item.name, item.from_type, item.r#type, location);
    }
  }

  if !envelope.diagnostics.is_empty() {
    let _ = writeln!(&mut out, "\n## Diagnostics\n\nCount: {}.", envelope.diagnostics.len());
    for diagnostic in &envelope.diagnostics {
      let location = diagnostic.path.as_deref().map(|path| format!(" @ {path}")).unwrap_or_default();
      let _ = writeln!(
        &mut out,
        "- **{}** `{}`{}: {}",
        diagnostic.severity, diagnostic.code, location, diagnostic.message
      );
    }
  }

  out
}

fn compile_error_to_diagnostic(error: &calcit_core::calcit::CalcitErr) -> ContextDiagnostic {
  ContextDiagnostic {
    code: error
      .code
      .clone()
      .unwrap_or_else(|| format!("E_{}", error.kind.to_string().to_uppercase())),
    phase: "preprocess",
    severity: "error",
    message: error.msg.clone(),
    path: error
      .location
      .as_ref()
      .map(|location| semantic_code_path(&location.coord.iter().map(|idx| *idx as usize).collect::<Vec<_>>())),
    intent: None,
    provenance: (*error.provenance).clone(),
  }
}

struct TypeAtPathAnalysis {
  data: TypeAtData,
  diagnostics: Vec<ContextDiagnostic>,
  next: Vec<String>,
  method_fingerprint: String,
}

#[allow(clippy::too_many_arguments)]
fn analyze_type_at_path(
  input_path: &str,
  namespace: &str,
  definition: &str,
  entry: &snapshot::CodeEntry,
  target_path: &[usize],
  processed_root: Option<&Calcit>,
  warnings: &[LocatedWarning],
  compile_error: Option<&calcit_core::calcit::CalcitErr>,
  cached_traced: &mut Option<Vec<runner::preprocess::SourceExpressionEvidence>>,
  cached_usages: &mut Option<Vec<runner::preprocess::ResolvedSourceUsage>>,
) -> Result<TypeAtPathAnalysis, String> {
  let target_node = navigate_to_path(&entry.code, target_path)?;
  let semantic_path = semantic_code_path(target_path);
  let expression = format_cirru_expression(&target_node);

  let source_target = code_to_calcit(
    &target_node,
    namespace,
    definition,
    target_path
      .iter()
      .map(|idx| u16::try_from(*idx).map_err(|_| format!("Path index {idx} exceeds Snapshot coordinate range")))
      .collect::<Result<Vec<_>, _>>()?,
  )?;
  let reader_expanded = matches!(target_node, Cirru::Leaf(_)) && matches!(source_target, Calcit::List(_));
  let source_method_call = matches!(&source_target, Calcit::List(items) if matches!(items.first(), Some(Calcit::Method(..))));
  let located_target = processed_root.and_then(|root| {
    find_preprocessed_node_at_path(
      root,
      &entry.code,
      namespace,
      definition,
      target_path,
      matches!(target_node, Cirru::List(_)),
    )
  });
  // Lowering can leave a child carrying the original call's coordinates.
  // A different call head is not proof that this child is the source call.
  let changed_call_head = matches!(
    type_at_call_head(&source_target),
    Some(Calcit::Symbol { .. } | Calcit::Import(_) | Calcit::Proc(_) | Calcit::Syntax(..) | Calcit::Tag(_))
  ) && matches!(target_node, Cirru::List(_))
    && located_target.is_some_and(|target| {
      type_at_call_head(&source_target).and_then(type_at_head_label) != type_at_call_head(target).and_then(type_at_head_label)
    });
  let generic_receiver = located_target
    .and_then(|target| infer_type_at_target(&source_target, Some(target)))
    .is_some_and(|annotation| matches!(annotation.as_ref(), CalcitTypeAnnotation::TypeVar(_)));
  let needs_source_trace = reader_expanded || source_method_call || changed_call_head || generic_receiver;
  let traced_target =
    if compile_error.is_none() && (needs_source_trace || (located_target.is_none() && matches!(target_node, Cirru::List(_)))) {
      let traced = cached_traced.get_or_insert_with(|| {
        runner::preprocess::trace_snapshot_source_expressions(
          &entry.code,
          namespace,
          definition,
          &RefCell::new(vec![]),
          &CallStackList::default(),
        )
        .unwrap_or_default()
      });
      runner::preprocess::unique_source_expression_at_path(traced, namespace, definition, target_path)
    } else {
      None
    };
  let processed_target = if needs_source_trace {
    traced_target.map(|item| &item.processed)
  } else {
    located_target.or_else(|| traced_target.map(|item| &item.processed))
  };
  let inference_target = processed_target.unwrap_or(&source_target);
  let inferred = traced_target
    .and_then(|item| item.inferred_type.clone())
    .or_else(|| infer_type_at_target(&source_target, processed_target));
  // Compiled imports carry no source coordinates, so a referenced definition
  // is recovered from the compiler's own resolution at this source leaf.
  let definition_reference = if inferred.is_none() && matches!(source_target, Calcit::Symbol { .. }) {
    type_at_definition_reference_cached(namespace, definition, target_path, cached_usages)
  } else {
    None
  };
  let inferred = inferred.or_else(|| {
    definition_reference
      .as_ref()
      .and_then(|reference| runner::preprocess::infer_static_definition_type(&reference.target_ns, &reference.target_def))
  });
  let expected = expected_type_at_path(entry, processed_root, namespace, definition, target_path);
  let inferred_rendered = inferred
    .as_ref()
    .map(|annotation| format_type_query_annotation(annotation.as_ref()))
    .transpose()?;
  let (expected_rendered, expected_from) = match expected.as_ref() {
    Some((annotation, source)) => (Some(format_type_query_annotation(annotation.as_ref())?), Some(source.clone())),
    None => (None, None),
  };
  let methods = inferred.as_ref().and_then(|annotation| {
    traced_target
      .and_then(runner::preprocess::SourceExpressionEvidence::static_method_contracts)
      .or_else(|| runner::preprocess::static_method_contracts(annotation.as_ref()))
      .map(|items| {
        items
          .into_iter()
          .map(|(method, contract)| context_method(method, contract))
          .collect::<Vec<_>>()
      })
  });
  let method_fingerprint = method_contract_fingerprint(&methods)?;

  let fn_features = context_features(entry.schema.as_ref());
  let dynamic_intent = if inferred
    .as_ref()
    .is_some_and(|annotation| matches!(annotation.as_ref(), CalcitTypeAnnotation::Dynamic))
    && fn_features.iter().any(|feature| feature == "js-ffi")
  {
    Some("intentional-js-ffi")
  } else if inferred
    .as_ref()
    .is_some_and(|annotation| matches!(annotation.as_ref(), CalcitTypeAnnotation::Dynamic))
  {
    Some("unresolved")
  } else {
    None
  };

  let mut diagnostics = warnings
    .iter()
    .filter(|warning| warning_matches_type_at(warning, namespace, definition, target_path))
    .map(warning_to_context_diagnostic)
    .collect::<Vec<_>>();
  if let Some(error) = compile_error {
    diagnostics.push(compile_error_to_diagnostic(error));
  }
  if inferred.is_none() {
    diagnostics.push(ContextDiagnostic {
      code: "W_TYPE_AT_UNRESOLVED".to_owned(),
      phase: "type-inference",
      severity: "warning",
      message: "Static inference could not determine a type for this expression without executing the program".to_owned(),
      path: Some(semantic_path.clone()),
      intent: dynamic_intent.map(str::to_owned),
      provenance: vec![],
    });
  }
  if let (Some(actual), Some((required, source))) = (inferred.as_ref(), expected.as_ref())
    && let Some(diagnostic) = type_at_expected_mismatch_diagnostic(actual.as_ref(), required.as_ref(), source, &semantic_path)
  {
    diagnostics.push(diagnostic);
  }

  let mut evidence = vec![match definition_reference.as_ref() {
    Some(reference) => type_at_definition_reference_evidence(reference, &semantic_path),
    None => type_at_evidence(inference_target, &semantic_path, processed_target.is_some()),
  }];
  if let Some(source) = &expected_from {
    evidence.push(TypeAtEvidence {
      kind: "expected-context".to_owned(),
      detail: source.clone(),
      path: target_path
        .split_last()
        .map(|(_, parent)| semantic_code_path(parent))
        .or_else(|| Some("code".to_owned())),
    });
  }
  let bindings = format_type_at_bindings(processed_root, processed_target)?;
  let confidence = type_at_confidence(inferred.as_deref());
  let lowering = type_at_lowering(&source_target, processed_target);
  let data = TypeAtData {
    id: format!("{namespace}/{definition}"),
    path: semantic_path,
    expression,
    tree: cirru_to_json_value(&target_node),
    inferred_type: inferred_rendered,
    expected_type: expected_rendered,
    expected_from,
    confidence,
    dynamic_intent,
    evidence,
    bindings,
    bindings_complete: false,
    static_methods: methods,
    lowering,
  };
  let command_prefix = format!("calcit {}", shell_quote(input_path));
  let quoted_target = shell_quote(&format!("{namespace}/{definition}"));
  let tree_path = if target_path.is_empty() {
    String::new()
  } else {
    format!(" --path {}", shell_quote(&format_path(target_path)))
  };
  let mut next = vec![format!("{command_prefix} tree show {quoted_target}{tree_path}")];
  if let Some(reference) = definition_reference.as_ref() {
    next.push(format!(
      "{command_prefix} query def {}",
      shell_quote(&format!("{}/{}", reference.target_ns, reference.target_def))
    ));
  }
  if confidence != "exact" {
    next.push(format!("{command_prefix} query schema {quoted_target}"));
    next.push(format!(
      "{command_prefix} analyze weak-types --ns {} --intent unresolved --format edn",
      shell_quote(namespace)
    ));
  }

  Ok(TypeAtPathAnalysis {
    data,
    diagnostics,
    next,
    method_fingerprint,
  })
}

pub(super) fn handle_type_at(input_path: &str, opts: &QueryTypeAtCommand, selected_entry: Option<&str>) -> Result<(), String> {
  if opts.all_bindings && !opts.path.is_empty() {
    return Err("`query type-at` accepts either `--path` or `--all-bindings`, not both.".to_owned());
  }
  if !opts.all_bindings && opts.path.is_empty() {
    return Err("`query type-at` requires at least one `--path` or `--all-bindings`.".to_owned());
  }

  let format = parse_query_render_format(&opts.format)?;
  let (namespace, requested_definition) = parse_target(&opts.target)?;
  let snapshot = load_snapshot_or_core_for_namespace(input_path, namespace, selected_entry)?;
  let file = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace `{namespace}` not found"))?;
  let lookup = resolve_definition_lookup(namespace, requested_definition, file.defs.keys().map(String::as_str), true)?;
  if let Some(warning) = lookup.warning.as_deref() {
    print_cli_warning_block(warning);
  }
  let definition = lookup.resolved;
  let entry = file.defs.get(&definition).expect("resolved definition exists");
  let source_revision = snapshot::definition_revision(entry)?;

  // Validate single-path navigation before preprocessing so invalid paths fail fast just like before.
  let parsed_paths: Vec<Vec<usize>> = if opts.all_bindings {
    vec![]
  } else {
    opts.path.iter().map(|raw| parse_type_at_path(raw)).collect::<Result<Vec<_>, _>>()?
  };
  if parsed_paths.len() == 1 {
    let _ = navigate_to_path(&entry.code, &parsed_paths[0])?;
  }

  prepare_program_for_type_query(&snapshot)?;
  let warnings = RefCell::<Vec<LocatedWarning>>::new(vec![]);
  let compile_error =
    runner::preprocess::compile_source_def_for_snapshot(namespace, &definition, &warnings, &CallStackList::default()).err();
  let compiled = program::lookup_compiled_def(namespace, &definition);
  let processed_root = compiled.as_ref().map(|compiled| &compiled.preprocessed_code);
  let warnings_list = warnings.borrow();

  if opts.all_bindings {
    let mut collector = AllBindingsCollector::new(&entry.code, namespace, &definition);
    if let Some(root) = processed_root {
      collector.walk(root, true)?;
    }
    let (return_type, declared_return_type) = infer_definition_return_type(entry, processed_root)?;
    let mut diagnostics = warnings_list
      .iter()
      .filter(|warning| {
        let loc = warning.location();
        loc.ns.as_ref() == namespace && loc.def.as_ref() == definition
      })
      .map(warning_to_context_diagnostic)
      .collect::<Vec<_>>();
    if let Some(error) = compile_error.as_ref() {
      diagnostics.push(compile_error_to_diagnostic(error));
    }

    let data = TypeAtAllBindingsData {
      id: format!("{namespace}/{definition}"),
      parameters: collector.parameters,
      locals: collector.locals,
      narrowed: collector.narrowed,
      return_type,
      declared_return_type,
    };
    let fingerprint = serde_json::to_string(&data).map_err(|error| format!("Failed to encode all-bindings data: {error}"))?;
    let revision = semantic_revision(&[&source_revision, &fingerprint]);
    let envelope = SemanticQueryEnvelope {
      schema_version: TYPE_AT_SCHEMA_VERSION,
      command: "query.type-at",
      revision,
      data,
      diagnostics,
      next: vec![],
    };
    match format {
      QueryRenderFormat::Human => print!("{}", render_type_at_all_bindings_human(&envelope)),
      QueryRenderFormat::Edn | QueryRenderFormat::Json => emit_query_structured(&envelope, format, "type-at all-bindings result")?,
    }
    return Ok(());
  }

  let mut cached_traced = None;
  let mut cached_usages = None;

  if parsed_paths.len() == 1 {
    let analysis = analyze_type_at_path(
      input_path,
      namespace,
      &definition,
      entry,
      &parsed_paths[0],
      processed_root,
      &warnings_list,
      compile_error.as_ref(),
      &mut cached_traced,
      &mut cached_usages,
    )?;
    let revision = semantic_revision(&[&source_revision, &analysis.method_fingerprint]);
    let envelope = SemanticQueryEnvelope {
      schema_version: TYPE_AT_SCHEMA_VERSION,
      command: "query.type-at",
      revision,
      data: analysis.data,
      diagnostics: analysis.diagnostics,
      next: analysis.next,
    };
    match format {
      QueryRenderFormat::Human => print!("{}", render_type_at_human(&envelope)),
      QueryRenderFormat::Edn | QueryRenderFormat::Json => emit_query_structured(&envelope, format, "type-at result")?,
    }
    return Ok(());
  }

  let mut items = Vec::with_capacity(parsed_paths.len());
  let mut all_diagnostics = Vec::new();
  let mut all_next = Vec::new();
  let mut seen_next = std::collections::HashSet::new();
  let mut fingerprints = vec![source_revision.clone()];
  let mut human_sections = Vec::with_capacity(parsed_paths.len());

  for target_path in &parsed_paths {
    let semantic_path = semantic_code_path(target_path);
    match analyze_type_at_path(
      input_path,
      namespace,
      &definition,
      entry,
      target_path,
      processed_root,
      &warnings_list,
      compile_error.as_ref(),
      &mut cached_traced,
      &mut cached_usages,
    ) {
      Ok(analysis) => {
        fingerprints.push(analysis.method_fingerprint.clone());
        if format == QueryRenderFormat::Human {
          let item_rev = semantic_revision(&[&source_revision, &analysis.method_fingerprint]);
          let item_envelope = SemanticQueryEnvelope {
            schema_version: TYPE_AT_SCHEMA_VERSION,
            command: "query.type-at",
            revision: item_rev,
            data: analysis.data,
            diagnostics: analysis.diagnostics,
            next: analysis.next,
          };
          human_sections.push(render_type_at_human(&item_envelope));
        } else {
          all_diagnostics.extend(analysis.diagnostics);
          for cmd in analysis.next {
            if seen_next.insert(cmd.clone()) {
              all_next.push(cmd);
            }
          }
          items.push(TypeAtBatchItem::Ok(Box::new(analysis.data)));
        }
      }
      Err(error) => {
        fingerprints.push(format!("err:{semantic_path}:{error}"));
        if format == QueryRenderFormat::Human {
          human_sections.push(format!(
            "# Type at `{namespace}/{definition}`\n\n- Path: `{semantic_path}`\n\n> Error: {error}\n"
          ));
        } else {
          all_diagnostics.push(ContextDiagnostic {
            code: super::query_failure_code("query.type-at", &error).to_owned(),
            phase: "query",
            severity: "error",
            message: error.clone(),
            path: Some(semantic_path.clone()),
            intent: None,
            provenance: vec![],
          });
          items.push(TypeAtBatchItem::Error {
            id: format!("{namespace}/{definition}"),
            path: semantic_path,
            error,
          });
        }
      }
    }
  }

  if format == QueryRenderFormat::Human {
    print!("{}", human_sections.join("\n---\n\n"));
    return Ok(());
  }

  let fp_refs: Vec<&str> = fingerprints.iter().map(String::as_str).collect();
  let revision = semantic_revision(&fp_refs);
  let envelope = SemanticQueryEnvelope {
    schema_version: TYPE_AT_SCHEMA_VERSION,
    command: "query.type-at",
    revision,
    data: TypeAtBatchData {
      id: format!("{namespace}/{definition}"),
      count: items.len(),
      items,
    },
    diagnostics: all_diagnostics,
    next: all_next,
  };
  emit_query_structured(&envelope, format, "batch type-at result")?;
  Ok(())
}
