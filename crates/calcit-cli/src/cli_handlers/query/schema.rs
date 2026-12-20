//! Schema formatting and builtin metadata helpers for `calcit query`.

use super::{load_snapshot_for_namespace, load_snapshot_for_namespaces, namespace_source, parse_target, semantic_revision};
use crate::cli_args::QuerySchemaCommand;
use crate::cli_handlers::common::{
  cirru_to_json_value, emit_cli_output, markdown_fenced_block, print_cli_warning_block, resolve_definition_lookup,
};
use crate::cli_handlers::structured_output::StructuredOutputFormat;
use calcit_core::CalcitTypeAnnotation;
use calcit_core::calcit::{CalcitProc, DYNAMIC_TYPE};
use calcit_core::runner;
use calcit_core::snapshot;
use cirru_parser::Cirru;
use serde::Serialize;
use std::fmt::Write as _;
use std::sync::Arc;

pub(super) struct SpecialBuiltinQueryMeta {
  pub(super) doc: &'static str,
  pub(super) schema: Arc<CalcitTypeAnnotation>,
  pub(super) runtime_arity: Option<RuntimeCallArity>,
  pub(super) examples: Vec<Cirru>,
  pub(super) expr_preview: &'static str,
  pub(super) cirru_note: &'static str,
  pub(super) semantic_tags: &'static [&'static str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(super) struct RuntimeCallArity {
  pub(super) min: usize,
  pub(super) max: Option<usize>,
}

/// Expose authoritative Proc omission metadata without inventing nullable value types
/// or inferring a wrapper's callable contract from its name or declared schema.
pub(super) fn core_runtime_call_arity(namespace: &str, definition: &str, entry: &snapshot::CodeEntry) -> Option<RuntimeCallArity> {
  let arity = core_runtime_proc(namespace, definition, entry)?.arity()?;
  Some(RuntimeCallArity {
    min: arity.min,
    max: arity.max,
  })
}

/// The builtin Proc a core definition runs, either directly or as a one-leaf alias.
pub(super) fn core_runtime_proc(namespace: &str, definition: &str, entry: &snapshot::CodeEntry) -> Option<CalcitProc> {
  if namespace != calcit_core::calcit::CORE_NS {
    return None;
  }
  let proc_name = if crate::public_api_check::is_core_runtime_intrinsic(namespace, definition, entry) {
    definition
  } else if let Cirru::Leaf(value) = &entry.code {
    value.as_ref()
  } else {
    return None;
  };
  proc_name.parse::<CalcitProc>().ok()
}

#[derive(Debug, Clone, Serialize)]
pub(super) struct ProcFailureInfo {
  pub(super) class: &'static str,
  #[serde(skip_serializing_if = "Option::is_none")]
  pub(super) condition: Option<&'static str>,
}

/// Failure class of the builtin Proc behind a core definition (#1558).
pub(super) fn core_proc_failure(namespace: &str, definition: &str, entry: &snapshot::CodeEntry) -> Option<ProcFailureInfo> {
  let failure = core_runtime_proc(namespace, definition, entry)?.failure();
  Some(ProcFailureInfo {
    class: failure.class_name(),
    condition: failure.condition(),
  })
}

pub(super) fn render_proc_failure(failure: &ProcFailureInfo) -> String {
  match failure.condition {
    Some(condition) => format!("`{}` when {condition}", failure.class),
    None => format!("`{}`", failure.class),
  }
}

pub(super) fn render_runtime_call_arity(arity: RuntimeCallArity) -> String {
  match arity.max {
    Some(max) if max == arity.min => format!("{}", arity.min),
    Some(max) => format!("{}..={max}", arity.min),
    None => format!("{}..", arity.min),
  }
}

fn special_builtin_dynamic_fn(arg_types: Vec<Arc<CalcitTypeAnnotation>>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::from_function_parts(arg_types, DYNAMIC_TYPE.clone()))
}

fn parse_special_builtin_examples(snippets: &[&str]) -> Result<Vec<Cirru>, String> {
  let mut examples = Vec::with_capacity(snippets.len());
  for snippet in snippets {
    let parsed = cirru_parser::parse(snippet).map_err(|e| format!("Failed to parse builtin example `{snippet}`: {e}"))?;
    let Some(example) = parsed.into_iter().next() else {
      return Err(format!("Builtin example is empty: {snippet}"));
    };
    examples.push(example);
  }
  Ok(examples)
}

pub(super) fn lookup_special_builtin_query_meta(namespace: &str, definition: &str) -> Result<Option<SpecialBuiltinQueryMeta>, String> {
  if namespace != calcit_core::calcit::CORE_NS {
    return Ok(None);
  }

  let meta = match definition {
    "to-calcit-data" => Some(SpecialBuiltinQueryMeta {
      doc: "convert JS values recursively (call as calcit.js/to-calcit-data in :js-ffi); optional second Bool noKeyword defaults to false (keyword text becomes Tag); true preserves String values and object keys; existing Calcit containers are unchanged",
      schema: special_builtin_dynamic_fn(vec![DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::Bool)]),
      runtime_arity: Some(RuntimeCallArity { min: 1, max: Some(2) }),
      examples: parse_special_builtin_examples(&[
        "calcit.js/to-calcit-data $ calcit.js/js-array 1 ([] 2 3) |hello",
        "calcit.js/to-calcit-data $ calcit.js/&js-object |a 1 |:b 2 :c ([] 3 4)",
        "assert= ([] |:keyword) $ calcit.js/to-calcit-data (calcit.js/js-array |:keyword) true",
        "assert= ([] :keyword) $ calcit.js/to-calcit-data (calcit.js/js-array |:keyword) false",
        "assert= ([] :keyword) $ calcit.js/to-calcit-data $ calcit.js/js-array |:keyword",
      ])?,
      expr_preview: "builtin proc to-calcit-data (JS interop helper)",
      cirru_note: "(builtin proc; runtime helper without snapshot source)",
      semantic_tags: &["js-ffi"],
    }),
    "to-js-data" => Some(SpecialBuiltinQueryMeta {
      doc: "convert Calcit data into JS-compatible data recursively (call as calcit.js/to-js-data in :js-ffi); JS FFI keeps value and options dynamically typed",
      schema: special_builtin_dynamic_fn(vec![DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone()]),
      runtime_arity: None,
      examples: parse_special_builtin_examples(&[
        "calcit.js/to-js-data $ [] 1 2 3",
        "calcit.js/to-js-data $ &{} |a 1 :b ([] 2 3)",
        "calcit.js/to-js-data ([] 1 2 3) $ {} (:js-array true)",
      ])?,
      expr_preview: "builtin proc to-js-data (JS interop helper)",
      cirru_note: "(builtin proc; runtime helper without snapshot source)",
      semantic_tags: &["js-ffi"],
    }),
    "to-cirru-edn" => Some(SpecialBuiltinQueryMeta {
      doc: "convert Calcit data into Cirru EDN data (call as calcit.js/to-cirru-edn in JS FFI contexts)",
      schema: special_builtin_dynamic_fn(vec![DYNAMIC_TYPE.clone()]),
      runtime_arity: None,
      examples: parse_special_builtin_examples(&["calcit.js/to-cirru-edn $ {} (:a 1) (:b $ [] 2 3)"])?,
      expr_preview: "builtin proc to-cirru-edn (data conversion helper)",
      cirru_note: "(builtin proc; runtime helper without snapshot source)",
      semantic_tags: &[],
    }),
    "extract-cirru-edn" => Some(SpecialBuiltinQueryMeta {
      doc: "extract Cirru EDN data into regular Calcit values when possible (call as calcit.js/extract-cirru-edn in JS FFI contexts)",
      schema: special_builtin_dynamic_fn(vec![DYNAMIC_TYPE.clone()]),
      runtime_arity: None,
      examples: parse_special_builtin_examples(&["calcit.js/extract-cirru-edn $ calcit.js/to-cirru-edn $ {} (:a 1)"])?,
      expr_preview: "builtin proc extract-cirru-edn (data conversion helper)",
      cirru_note: "(builtin proc; runtime helper without snapshot source)",
      semantic_tags: &[],
    }),
    "js-array" => Some(SpecialBuiltinQueryMeta {
      doc: "build a JS array value in JS interop contexts (call as calcit.js/js-array in :js-ffi)",
      schema: runner::preprocess::special_js_intrinsic_signature("js-array").expect("js-array intrinsic signature"),
      runtime_arity: None,
      examples: parse_special_builtin_examples(&[
        "calcit.js/js-array 1 |two true",
        "calcit.js/to-calcit-data $ calcit.js/js-array 1 2 3",
      ])?,
      expr_preview: "builtin proc js-array (JS interop helper)",
      cirru_note: "(builtin proc; runtime helper without snapshot source)",
      semantic_tags: &["js-ffi"],
    }),
    "&js-object" => Some(SpecialBuiltinQueryMeta {
      doc: "build a plain JS object value from alternating key/value pairs in JS interop contexts (call as calcit.js/&js-object in :js-ffi)",
      schema: runner::preprocess::special_js_intrinsic_signature("&js-object").expect("&js-object intrinsic signature"),
      runtime_arity: None,
      examples: parse_special_builtin_examples(&[
        "calcit.js/&js-object |name |Ada |active true",
        "calcit.js/to-calcit-data $ calcit.js/&js-object |a 1 :b ([] 2 3)",
      ])?,
      expr_preview: "builtin proc &js-object (JS interop helper)",
      cirru_note: "(builtin proc; runtime helper without snapshot source)",
      semantic_tags: &["js-ffi"],
    }),
    _ => None,
  };

  Ok(meta)
}

pub(super) fn query_schema_cirru(annotation: &CalcitTypeAnnotation, wrapped: bool) -> Result<Option<Cirru>, String> {
  // Show the compact spelling stored in `:schema`; shapes without one keep the canonical EDN.
  // Unwrapped callers (JSON data, reference coordinates) stay on the canonical shape.
  if wrapped
    && !matches!(annotation, CalcitTypeAnnotation::Dynamic)
    && let Some(compact) = snapshot::compact_type_display(&query_schema_edn(annotation, wrapped))
  {
    return Ok(Some(compact));
  }
  canonical_schema_cirru(annotation, wrapped)
}

/// Schema stored on a project definition. An omitted schema shares the
/// Dynamic singleton and has no display; a written `Dynamic` is a reviewed
/// open contract and is shown as such.
pub(super) fn definition_schema_cirru(schema: &Arc<CalcitTypeAnnotation>, wrapped: bool) -> Result<Option<Cirru>, String> {
  match schema.as_ref() {
    CalcitTypeAnnotation::Dynamic if !snapshot::schema_annotation_is_missing(schema) => Ok(Some(Cirru::Leaf("Dynamic".into()))),
    annotation => query_schema_cirru(annotation, wrapped),
  }
}

pub(super) fn query_schema_edn(annotation: &CalcitTypeAnnotation, wrapped: bool) -> cirru_edn::Edn {
  match annotation {
    CalcitTypeAnnotation::Fn(fn_annot) if wrapped => fn_annot.to_wrapped_schema_edn(),
    CalcitTypeAnnotation::Fn(fn_annot) => fn_annot.to_schema_edn(),
    CalcitTypeAnnotation::Macro(signature) => signature.to_wrapped_schema_edn(),
    other => other.to_type_edn(),
  }
}

/// Canonical `:: 'Fn $ {} …` syntax, for machine-readable exports.
pub(super) fn canonical_schema_cirru(annotation: &CalcitTypeAnnotation, wrapped: bool) -> Result<Option<Cirru>, String> {
  if matches!(annotation, CalcitTypeAnnotation::Dynamic) {
    return Ok(None);
  }
  let schema_edn = query_schema_edn(annotation, wrapped);
  snapshot::schema_edn_to_cirru(&schema_edn).map(|cirru| {
    let normalized = match cirru {
      Cirru::List(items) if items.len() == 2 && matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "do") => {
        items[1].clone()
      }
      other => other,
    };
    Some(normalized)
  })
}

pub(super) fn normalize_single_schema_display(text: String) -> String {
  let trimmed = text.trim();
  trimmed.strip_prefix("do ").unwrap_or(trimmed).to_owned()
}

pub(super) fn format_query_schema_oneline(cirru: &Cirru) -> Result<String, String> {
  match cirru {
    Cirru::Leaf(value) => Ok(value.to_string()),
    Cirru::List(_) => cirru.format_one_liner().map(normalize_single_schema_display),
  }
}

/// Format a definition's schema annotation into a compact single-line canonical Cirru string.
/// Returns `None` when the schema is omitted (the missing-schema `Dynamic` singleton).
pub(crate) fn format_definition_schema_oneline(schema: &Arc<CalcitTypeAnnotation>) -> Option<String> {
  let cirru = definition_schema_cirru(schema, true).ok()??;
  format_query_schema_oneline(&cirru).ok()
}

/// Format a special builtin's schema into a compact single-line canonical Cirru string when known.
pub(crate) fn lookup_special_builtin_schema_oneline(namespace: &str, definition: &str) -> Option<String> {
  let meta = lookup_special_builtin_query_meta(namespace, definition).ok()??;
  let cirru = query_schema_cirru(meta.schema.as_ref(), true).ok()??;
  format_query_schema_oneline(&cirru).ok()
}

pub(super) fn format_query_schema(annotation: &CalcitTypeAnnotation, wrapped: bool) -> String {
  format_schema_display(query_schema_cirru(annotation, wrapped))
}

pub(super) fn format_schema_display(schema: Result<Option<Cirru>, String>) -> String {
  match schema {
    Ok(Some(Cirru::Leaf(value))) => value.to_string(),
    Ok(Some(cirru @ Cirru::List(_))) => cirru_parser::format(std::slice::from_ref(&cirru), true.into())
      .map(normalize_single_schema_display)
      .unwrap_or_else(|_| "(failed to format)".to_string()),
    Ok(None) => "(none)".to_string(),
    Err(error) => format!("(schema error: {error})"),
  }
}

pub(super) fn format_schema_query_json(
  id: &str,
  source: &str,
  annotation: &CalcitTypeAnnotation,
  revision: String,
  runtime_arity: Option<RuntimeCallArity>,
) -> Result<String, String> {
  format_schema_cirru_query_json(id, source, query_schema_cirru(annotation, true)?, revision, runtime_arity)
}

/// Built-in checker rule lines for a calcit.core signature marked
/// `(:open :intrinsic)` (#2649); `None` for every other definition.
pub(super) fn intrinsic_checker_rules(
  namespace: &str,
  definition: &str,
  schema: &CalcitTypeAnnotation,
) -> Option<&'static [&'static str]> {
  if namespace != calcit_core::calcit::CORE_NS {
    return None;
  }
  match schema {
    CalcitTypeAnnotation::Fn(signature) if signature.open_reason.0 == Some(calcit_core::calcit::FnOpenReason::Intrinsic) => {
      calcit_core::runner::preprocess::intrinsic_rule_summary(definition)
    }
    _ => None,
  }
}

pub(super) fn write_intrinsic_checker_rules(out: &mut String, rules: &[&str]) {
  let _ = writeln!(
    out,
    "\n## Checker rules\n\nThe schema keeps the open shape the runtime accepts; the checker decides the types per receiver:\n"
  );
  for rule in rules {
    let _ = writeln!(out, "- `{rule}`");
  }
}

pub(super) fn schema_cases_lines(schema: &CalcitTypeAnnotation) -> Result<Option<Vec<String>>, String> {
  let CalcitTypeAnnotation::Fn(signature) = schema else {
    return Ok(None);
  };
  if signature.cases.is_empty() {
    return Ok(None);
  }
  let mut lines = Vec::with_capacity(signature.cases.len());
  for case in signature.cases.iter() {
    let case_annotation = CalcitTypeAnnotation::Fn(case.clone());
    if let Some(cirru) = query_schema_cirru(&case_annotation, true)? {
      lines.push(format_query_schema_oneline(&cirru)?);
    }
  }
  Ok((!lines.is_empty()).then_some(lines))
}

pub(super) fn write_schema_cases(out: &mut String, cases: &[String]) {
  let _ = writeln!(out, "\n## Cases\n");
  for case in cases {
    let _ = writeln!(out, "- `{case}`");
  }
}

pub(super) fn format_schema_cirru_query_json(
  id: &str,
  source: &str,
  schema: Option<Cirru>,
  revision: String,
  runtime_arity: Option<RuntimeCallArity>,
) -> Result<String, String> {
  let canonical_schema = schema.as_ref().map(format_query_schema_oneline).transpose()?;
  let tree = schema.as_ref().map(cirru_to_json_value);
  let mut envelope = serde_json::json!({
    "schema_version": 1,
    "command": "query.schema",
    "revision": revision,
    "data": {
      "id": id,
      "source": source,
      "canonical_schema": canonical_schema,
      "tree": tree,
    },
    "diagnostics": [],
  });
  if let Some(arity) = runtime_arity {
    envelope["data"]["runtime_arity"] =
      serde_json::to_value(arity).map_err(|error| format!("Failed to encode runtime arity: {error}"))?;
  }
  serde_json::to_string_pretty(&envelope).map_err(|error| format!("Failed to encode schema query JSON: {error}"))
}

fn resolve_schema_item(
  snapshot: &snapshot::Snapshot,
  namespace: &str,
  definition: &str,
) -> Result<(serde_json::Value, String, String, bool), String> {
  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;

  if !file_data.defs.contains_key(definition)
    && let Some(meta) = lookup_special_builtin_query_meta(namespace, definition)?
  {
    let id = format!("{namespace}/{definition}");
    let schema = query_schema_cirru(meta.schema.as_ref(), true)?;
    let canonical_schema = schema.as_ref().map(format_query_schema_oneline).transpose()?;
    let tree = schema.as_ref().map(cirru_to_json_value);
    let schema_fingerprint = format_query_schema(meta.schema.as_ref(), true);
    let arity_fingerprint = meta.runtime_arity.map(render_runtime_call_arity).unwrap_or_default();
    let revision = semantic_revision(&[meta.doc, &schema_fingerprint, &arity_fingerprint]);
    let mut item = serde_json::json!({
      "id": id,
      "source": "core-builtin",
      "canonical_schema": canonical_schema,
      "tree": tree,
      "revision": revision,
    });
    if let Some(arity) = meta.runtime_arity {
      item["runtime_arity"] = serde_json::to_value(arity).map_err(|error| format!("Failed to encode runtime arity: {error}"))?;
    }
    let mut human = String::new();
    let _ = writeln!(&mut human, "# Schema for `{namespace}/{definition}`\n");
    if let Some(arity) = meta.runtime_arity {
      let _ = writeln!(&mut human, "- Runtime Proc arity: `{}`\n", render_runtime_call_arity(arity));
    }
    human.push_str(&markdown_fenced_block("cirru", &schema_fingerprint));
    return Ok((item, revision, human, false));
  }

  let lookup = resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), true)?;
  let render_to_stderr = lookup.warning.is_some();
  if let Some(warning) = lookup.warning.as_deref() {
    print_cli_warning_block(warning);
  }
  let resolved_definition = lookup.resolved;
  let code_entry = file_data
    .defs
    .get(resolved_definition.as_str())
    .expect("resolved definition exists");

  let schema_cases = schema_cases_lines(code_entry.schema.as_ref())?;
  let checker_rules = intrinsic_checker_rules(namespace, resolved_definition.as_str(), code_entry.schema.as_ref());
  let schema_cirru = definition_schema_cirru(&code_entry.schema, true)?;
  let canonical_schema = schema_cirru.as_ref().map(format_query_schema_oneline).transpose()?;
  let tree = schema_cirru.as_ref().map(cirru_to_json_value);
  let revision = snapshot::definition_revision(code_entry)?;
  let id = format!("{namespace}/{resolved_definition}");

  let mut item = serde_json::json!({
    "id": id,
    "source": namespace_source(snapshot, namespace),
    "canonical_schema": canonical_schema,
    "tree": tree,
    "revision": revision,
  });
  if let Some(cases) = &schema_cases {
    item["cases"] = serde_json::json!(cases);
  }
  if let Some(rules) = checker_rules {
    item["checker_rules"] = serde_json::json!(rules);
  }

  let mut human = String::new();
  if let Some(cirru) = schema_cirru {
    let _ = writeln!(&mut human, "# Schema for `{namespace}/{resolved_definition}`\n");
    human.push_str(&markdown_fenced_block("cirru", &format_query_schema_oneline(&cirru)?));
    if let Some(cases) = &schema_cases {
      write_schema_cases(&mut human, cases);
    }
    if let Some(rules) = checker_rules {
      write_intrinsic_checker_rules(&mut human, rules);
    }
  } else {
    let _ = writeln!(
      &mut human,
      "# Schema for `{namespace}/{resolved_definition}`\n\n_No explicit schema._"
    );
  }

  Ok((item, revision, human, render_to_stderr))
}

/// Show multiple definition schemas in a single Snapshot load pass.
pub(super) fn handle_schema_batch(
  input_path: &str,
  opts: &QuerySchemaCommand,
  format: StructuredOutputFormat,
  entry: Option<&str>,
) -> Result<(), String> {
  let structured = format != StructuredOutputFormat::Human;
  let raw_targets = opts.targets();
  let mut parsed_targets = Vec::with_capacity(raw_targets.len());
  for raw in &raw_targets {
    parsed_targets.push(parse_target(raw)?);
  }
  let namespaces: Vec<&str> = parsed_targets.iter().map(|(ns, _)| *ns).collect();
  let snapshot = load_snapshot_for_namespaces(input_path, &namespaces, entry)?;

  if structured {
    let mut items = Vec::with_capacity(parsed_targets.len());
    let mut diagnostics = Vec::new();
    let mut revision_parts = Vec::with_capacity(parsed_targets.len());

    for &(namespace, definition) in &parsed_targets {
      match resolve_schema_item(&snapshot, namespace, definition) {
        Ok((item, rev, _, _)) => {
          revision_parts.push(rev);
          items.push(item);
        }
        Err(error) => {
          let id = format!("{namespace}/{definition}");
          revision_parts.push(format!("err:{id}:{error}"));
          items.push(serde_json::json!({
            "id": id,
            "error": error,
          }));
          diagnostics.push(serde_json::json!({
            "code": super::query_failure_code("query.schema", &error),
            "phase": "query",
            "severity": "error",
            "message": error,
            "target": id,
          }));
        }
      }
    }

    let rev_refs: Vec<&str> = revision_parts.iter().map(String::as_str).collect();
    let revision = semantic_revision(&rev_refs);
    let envelope = serde_json::json!({
      "schema_version": 1,
      "command": "query.schema",
      "revision": revision,
      "data": {
        "count": items.len(),
        "items": items,
      },
      "diagnostics": diagnostics,
    });
    let text = serde_json::to_string_pretty(&envelope).map_err(|error| format!("Failed to encode batch schema query JSON: {error}"))?;
    format.print_json_text(&text)?;
    return Ok(());
  }

  let mut sections = Vec::with_capacity(parsed_targets.len());
  let mut any_warning = false;
  for &(namespace, definition) in &parsed_targets {
    match resolve_schema_item(&snapshot, namespace, definition) {
      Ok((_, _, human, warn)) => {
        any_warning |= warn;
        sections.push(human);
      }
      Err(error) => {
        sections.push(format!("# Schema for `{namespace}/{definition}`\n\n> Error: {error}\n"));
      }
    }
  }
  let combined = sections.join("\n---\n\n");
  emit_cli_output(&combined, any_warning);
  Ok(())
}

/// Show definition schema
pub(super) fn handle_schema(
  input_path: &str,
  namespace: &str,
  definition: &str,
  format: StructuredOutputFormat,
  entry: Option<&str>,
) -> Result<(), String> {
  let structured = format != StructuredOutputFormat::Human;
  let snapshot = load_snapshot_for_namespace(input_path, namespace, entry)?;

  let file_data = snapshot
    .files
    .get(namespace)
    .ok_or_else(|| format!("Namespace '{namespace}' not found"))?;

  if !file_data.defs.contains_key(definition)
    && let Some(meta) = lookup_special_builtin_query_meta(namespace, definition)?
  {
    let mut out = String::new();
    if structured {
      let id = format!("{namespace}/{definition}");
      let schema_fingerprint = format_query_schema(meta.schema.as_ref(), true);
      let arity_fingerprint = meta.runtime_arity.map(render_runtime_call_arity).unwrap_or_default();
      format.print_json_text(&format_schema_query_json(
        &id,
        "core-builtin",
        meta.schema.as_ref(),
        semantic_revision(&[meta.doc, &schema_fingerprint, &arity_fingerprint]),
        meta.runtime_arity,
      )?)?;
      return Ok(());
    } else {
      let _ = writeln!(&mut out, "# Schema for `{namespace}/{definition}`\n");
      if let Some(arity) = meta.runtime_arity {
        let _ = writeln!(&mut out, "- Runtime Proc arity: `{}`\n", render_runtime_call_arity(arity));
      }
      out.push_str(&markdown_fenced_block("cirru", &format_query_schema(meta.schema.as_ref(), true)));
    }
    emit_cli_output(&out, false);
    return Ok(());
  }

  let lookup = resolve_definition_lookup(namespace, definition, file_data.defs.keys().map(|name| name.as_str()), true)?;
  let render_to_stderr = lookup.warning.is_some();
  if let Some(warning) = lookup.warning.as_deref() {
    print_cli_warning_block(warning);
  }
  let resolved_definition = lookup.resolved;

  let code_entry = file_data
    .defs
    .get(resolved_definition.as_str())
    .expect("resolved definition exists");

  let mut out = String::new();

  let schema_cases = schema_cases_lines(code_entry.schema.as_ref())?;
  let checker_rules = intrinsic_checker_rules(namespace, resolved_definition.as_str(), code_entry.schema.as_ref());
  if structured {
    let id = format!("{namespace}/{resolved_definition}");
    let text = format_schema_cirru_query_json(
      &id,
      &namespace_source(&snapshot, namespace),
      definition_schema_cirru(&code_entry.schema, true)?,
      snapshot::definition_revision(code_entry)?,
      None,
    )?;
    let text = if schema_cases.is_some() || checker_rules.is_some() {
      let mut envelope: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| format!("Failed to decode schema query JSON: {error}"))?;
      if let Some(cases) = &schema_cases {
        envelope["data"]["cases"] = serde_json::json!(cases);
      }
      if let Some(rules) = checker_rules {
        envelope["data"]["checker_rules"] = serde_json::json!(rules);
      }
      serde_json::to_string_pretty(&envelope).map_err(|error| format!("Failed to encode schema query JSON: {error}"))?
    } else {
      text
    };
    format.print_json_text(&text)?;
    return Ok(());
  }

  if let Some(cirru) = definition_schema_cirru(&code_entry.schema, true)? {
    let _ = writeln!(&mut out, "# Schema for `{namespace}/{resolved_definition}`\n");
    out.push_str(&markdown_fenced_block("cirru", &format_query_schema_oneline(&cirru)?));
    if let Some(cases) = &schema_cases {
      write_schema_cases(&mut out, cases);
    }
    if let Some(rules) = checker_rules {
      write_intrinsic_checker_rules(&mut out, rules);
    }
  } else {
    let _ = writeln!(
      &mut out,
      "# Schema for `{namespace}/{resolved_definition}`\n\n_No explicit schema._"
    );
  }

  emit_cli_output(&out, render_to_stderr);
  Ok(())
}
