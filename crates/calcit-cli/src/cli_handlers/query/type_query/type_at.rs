//! `query type-at` path analysis, batch/all-bindings dispatch, and human rendering.

use super::super::context::{ContextDiagnostic, context_features, context_method, method_contract_fingerprint, render_context_method};
use super::super::{
  QueryRenderFormat, SemanticQueryEnvelope, TYPE_AT_SCHEMA_VERSION, emit_query_structured, load_snapshot_or_core_for_namespace,
  parse_query_render_format, parse_target, query_failure_code, semantic_revision,
};
use super::all_bindings::{AllBindingsCollector, infer_definition_return_type, render_type_at_all_bindings_human};
use super::correlate::{
  expected_type_at_path, find_preprocessed_node_at_path, format_cirru_expression, infer_type_at_target, parse_type_at_path,
  semantic_code_path,
};
use super::lowering::{
  compile_error_to_diagnostic, format_type_at_bindings, type_at_call_head, type_at_confidence, type_at_definition_reference_cached,
  type_at_definition_reference_evidence, type_at_evidence, type_at_expected_mismatch_diagnostic, type_at_head_label, type_at_lowering,
  warning_matches_type_at, warning_to_context_diagnostic,
};
use super::models::{TypeAtAllBindingsData, TypeAtBatchData, TypeAtBatchItem, TypeAtData, TypeAtEvidence};
use super::resolve::{format_type_query_annotation, prepare_program_for_type_query};
use crate::cli_args::QueryTypeAtCommand;
use crate::cli_handlers::common::{
  cirru_to_json_value, format_path, markdown_fenced_block, print_cli_warning_block, resolve_definition_lookup, shell_quote,
};
use crate::cli_handlers::edit::navigate_to_path;
use crate::cli_handlers::stdout::cli_print as print;
use calcit_core::CalcitTypeAnnotation;
use calcit_core::calcit::{Calcit, LocatedWarning};
use calcit_core::call_stack::CallStackList;
use calcit_core::data::cirru::code_to_calcit;
use calcit_core::snapshot;
use calcit_core::{program, runner};
use cirru_parser::Cirru;
use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt::Write as _;

pub(in super::super) fn render_type_at_human(envelope: &SemanticQueryEnvelope<TypeAtData>) -> String {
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

pub(in super::super) fn handle_type_at(
  input_path: &str,
  opts: &QueryTypeAtCommand,
  selected_entry: Option<&str>,
) -> Result<(), String> {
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
  let mut seen_next = HashSet::new();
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
            code: query_failure_code("query.type-at", &error).to_owned(),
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
