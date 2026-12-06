use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::time::Instant;

use crate::cli_args::CheckPublicCommand;
use calcit_core::ProgramEntries;
use calcit_core::calcit::{CalcitErr, LocatedWarning};
use calcit_core::call_stack::CallStackList;
use calcit_core::runner;
use calcit_core::snapshot::{self, SnapshotTarget};
use cirru_parser::Cirru;
use serde_json::{Value, json};

use crate::type_coverage;

#[derive(Debug)]
struct DefinitionResult {
  id: String,
  namespace: String,
  definition: String,
  kind: &'static str,
  declared_target: Option<SnapshotTarget>,
  status: &'static str,
}

struct PreparedDefinition {
  id: String,
  namespace: String,
  definition: String,
  kind: &'static str,
  declared_target: Option<SnapshotTarget>,
  rejected: bool,
  runtime_intrinsic: bool,
}

pub(crate) fn is_core_runtime_intrinsic(namespace: &str, definition: &str, entry: &snapshot::CodeEntry) -> bool {
  if namespace != calcit_core::calcit::CORE_NS || !entry.tags.iter().any(|tag| tag.ref_str() == "builtin") {
    return false;
  }

  match &entry.code {
    Cirru::Leaf(symbol) => symbol.as_ref() == "&runtime-implementation",
    Cirru::List(items) if items.len() == 1 => matches!(&items[0], Cirru::Leaf(symbol) if symbol.as_ref() == "&runtime-implementation"),
    Cirru::List(items) if items.len() == 3 => {
      matches!(&items[0], Cirru::Leaf(head) if head.as_ref() == "def")
        && matches!(&items[1], Cirru::Leaf(name) if name.as_ref() == definition)
        && matches!(&items[2], Cirru::Leaf(symbol) if symbol.as_ref() == "&runtime-implementation")
    }
    _ => false,
  }
}

fn definition_target(entry: &snapshot::CodeEntry) -> Result<Option<SnapshotTarget>, String> {
  let Some(ffi) = &entry.ffi else {
    return Ok(None);
  };
  snapshot::parse_ffi_target(ffi)
}

fn resolve_cli_public_check_context(snapshot: &snapshot::Snapshot) -> (Option<ProgramEntries>, Option<std::path::PathBuf>) {
  use argh::FromArgs;
  let raw_args = std::env::args_os()
    .map(|arg| arg.to_string_lossy().into_owned())
    .collect::<Vec<_>>();
  let Some((bin, rest)) = raw_args.split_first() else {
    return (None, None);
  };
  let rest_refs = rest.iter().map(String::as_str).collect::<Vec<_>>();
  let Ok(parsed) = crate::cli_args::ToplevelCalcit::from_args(&[bin.as_str()], &rest_refs) else {
    return (None, None);
  };
  let is_check_only =
    parsed.check_only || matches!(&parsed.subcommand, Some(crate::cli_args::CalcitCommand::EmitJs(js_opts)) if js_opts.check_only);
  if !is_check_only || parsed.ns.is_empty() {
    return (None, None);
  }
  let Ok(selected_entry) = snapshot.active_entry() else {
    return (None, None);
  };
  let init_fn = parsed.init_fn.as_deref().unwrap_or(&selected_entry.init_fn);
  let reload_fn = parsed.reload_fn.as_deref().unwrap_or(&selected_entry.reload_fn);
  let entries = calcit_core::util::string::extract_ns_def(init_fn)
    .and_then(|(init_ns, init_def)| {
      calcit_core::util::string::extract_ns_def(reload_fn).map(|(reload_ns, reload_def)| ProgramEntries {
        init_fn: std::sync::Arc::from(init_fn),
        reload_fn: std::sync::Arc::from(reload_fn),
        init_ns: init_ns.into(),
        init_def: init_def.into(),
        reload_ns: reload_ns.into(),
        reload_def: reload_def.into(),
      })
    })
    .ok();
  let input_path = std::path::Path::new(&parsed.input);
  let base_dir = input_path
    .parent()
    .map(|dir| {
      if dir.as_os_str().is_empty() {
        std::path::PathBuf::from(".")
      } else {
        dir.to_path_buf()
      }
    })
    .or_else(|| Some(std::path::PathBuf::from(".")));
  (entries, base_dir)
}

fn error_diagnostic(error: &CalcitErr, definition_id: &str) -> Value {
  json!({
    "code": error.code.as_deref().unwrap_or("E_PUBLIC_CHECK_PREPROCESS"),
    "phase": "preprocess",
    "severity": "error",
    "definition": definition_id,
    "kind": error.kind.to_string().to_lowercase(),
    "message": error.headline(),
    "location": error.location.as_ref().map(|location| json!({
      "ns": location.ns.to_string(),
      "def": location.def.to_string(),
      "coord": location.coord.to_vec(),
    })),
    "hint": error.hint,
    "provenance": error.provenance,
  })
}

fn warning_diagnostic(warning: &LocatedWarning) -> Value {
  let mut row = warning.as_json();
  if let Value::Object(fields) = &mut row {
    fields.insert("phase".to_owned(), json!("preprocess"));
    fields.insert("severity".to_owned(), json!("warning"));
  }
  row
}

fn result_json(row: &DefinitionResult) -> Value {
  json!({
    "id": row.id,
    "namespace": row.namespace,
    "definition": row.definition,
    "kind": row.kind,
    "declared_target": row.declared_target.map(SnapshotTarget::as_str),
    "status": row.status,
  })
}

fn check_definition(
  namespace: &str,
  definition: &str,
  id: &str,
  warnings: &RefCell<Vec<LocatedWarning>>,
  diagnostics: &mut Vec<Value>,
) -> &'static str {
  let warning_count = warnings.borrow().len();
  let outcome = runner::preprocess::ensure_ns_def_compiled(namespace, definition, warnings, &CallStackList::default());
  // During the proof audit, warnings owned by a macro implementation describe
  // syntax production; drop them before they decide this row's status.
  runner::preprocess::drop_macro_owned_proof_warnings(warnings, warning_count);
  match outcome {
    Ok(()) if warnings.borrow().len() == warning_count => "passed",
    Ok(()) => "warning",
    Err(error) => {
      diagnostics.push(error_diagnostic(&error, id));
      diagnostics.extend(error.warnings.iter().map(warning_diagnostic));
      "failed"
    }
  }
}

pub fn run(options: &CheckPublicCommand, snapshot: &snapshot::Snapshot, project_namespaces: &HashSet<String>) -> Result<(), String> {
  if !matches!(options.format.as_str(), "human" | "text" | "edn" | "json") {
    return Err(format!(
      "Unknown public check output format `{}`. Expected `human`, `edn`, or `json`.",
      options.format
    ));
  }

  let _static_core = options.static_core.then(runner::preprocess::StaticCoreModeGuard::enabled);
  let started = Instant::now();
  let requested_namespaces = options.ns.iter().cloned().collect::<BTreeSet<_>>();
  let active_entry = snapshot.active_entry()?;
  let active_target = active_entry.target;
  let active_feature_policy = &active_entry.feature_policy;
  let mut diagnostics = Vec::<Value>::new();
  let mut selected = Vec::<(String, String, &snapshot::CodeEntry)>::new();

  if requested_namespaces.is_empty() {
    diagnostics.push(json!({
      "code": "E_PUBLIC_CHECK_SCOPE_REQUIRED",
      "phase": "selection",
      "severity": "error",
      "message": "check-public requires at least one --ns namespace.",
    }));
  }
  if !options.static_core && active_target.is_none() {
    diagnostics.push(json!({
      "code": "E_PUBLIC_CHECK_TARGET_REQUIRED",
      "phase": "selection",
      "severity": "error",
      "message": format!("Entry `{}` has no :target; public checks require an explicit browser, node, native, or wasm target.", snapshot.active_entry_name()),
    }));
  }

  for namespace in &requested_namespaces {
    let Some(file) = snapshot.files.get(namespace) else {
      diagnostics.push(json!({
        "code": "E_PUBLIC_CHECK_NAMESPACE_NOT_FOUND",
        "phase": "selection",
        "severity": "error",
        "namespace": namespace,
        "message": format!("Selected namespace `{namespace}` is not loaded by entry `{}`.", snapshot.active_entry_name()),
      }));
      continue;
    };
    if !options.deps && !project_namespaces.contains(namespace) {
      diagnostics.push(json!({
        "code": "E_PUBLIC_CHECK_DEPENDENCY_SCOPE",
        "phase": "selection",
        "severity": "error",
        "namespace": namespace,
        "message": format!("Selected namespace `{namespace}` belongs to a dependency; pass --deps to admit it explicitly."),
      }));
      continue;
    }
    if file.defs.is_empty() {
      diagnostics.push(json!({
        "code": "E_PUBLIC_CHECK_EMPTY_NAMESPACE",
        "phase": "selection",
        "severity": "error",
        "namespace": namespace,
        "message": format!("Selected namespace `{namespace}` contains no definitions; zero coverage is not a successful check."),
      }));
      continue;
    }
    let mut definitions = file.defs.iter().collect::<Vec<_>>();
    definitions.sort_by_key(|(definition, _)| *definition);
    selected.extend(
      definitions
        .into_iter()
        .map(|(definition, entry)| (namespace.clone(), definition.clone(), entry)),
    );
  }

  let revision_ids = selected
    .iter()
    .map(|(namespace, definition, _)| (namespace.clone(), definition.clone()))
    .collect::<Vec<_>>();
  let selected_count = revision_ids.len();
  let selection_complete = diagnostics.is_empty();
  let revision = type_coverage::analysis_revision(snapshot, &revision_ids)?;
  let warnings = RefCell::new(Vec::<LocatedWarning>::new());
  let mut results = Vec::<DefinitionResult>::new();
  let mut checked_definition_ids = Vec::<String>::new();
  let mut prepared = Vec::<PreparedDefinition>::new();

  let include_core = requested_namespaces.iter().any(|ns| calcit_core::calcit::is_bundled_core_ns(ns));
  let (cli_entries, cli_base_dir) = resolve_cli_public_check_context(snapshot);
  let non_js_reachable =
    if selection_complete && !options.static_core && active_target.is_some() && !crate::strict_check::is_js_target(active_target) {
      crate::strict_check::collect_non_js_reachable_definitions(
        snapshot,
        crate::strict_check::NonJsReachabilityOptions {
          selected_entries: cli_entries.as_ref(),
          base_dir: cli_base_dir.as_deref(),
          include_core,
          intrinsics: None,
        },
      )?
    } else {
      None
    };

  if options.static_core || active_target.is_some() {
    for (namespace, definition, entry) in selected {
      let id = format!("{namespace}/{definition}");
      let kind = type_coverage::analyze_code_entry(&namespace, &definition, entry).kind.as_str();
      let declared_target = match definition_target(entry) {
        Ok(value) => value,
        Err(message) => {
          diagnostics.push(json!({
            "code": "E_PUBLIC_CHECK_INVALID_TARGET",
            "phase": "target",
            "severity": "error",
            "definition": id,
            "message": message,
          }));
          prepared.push(PreparedDefinition {
            id,
            namespace,
            definition,
            kind,
            declared_target: None,
            rejected: true,
            runtime_intrinsic: false,
          });
          continue;
        }
      };
      if options.static_core
        && let Some(expected) = declared_target
      {
        diagnostics.push(json!({
          "code": runner::preprocess::STATIC_CORE_BOUNDARY_ERROR,
          "phase": "target",
          "severity": "error",
          "definition": id,
          "message": format!("Definition `{id}` declares host `:ffi :target :{}`, which is not allowed in portable Static Core.", expected.as_str()),
        }));
        prepared.push(PreparedDefinition {
          id,
          namespace,
          definition,
          kind,
          declared_target,
          rejected: true,
          runtime_intrinsic: false,
        });
        continue;
      }
      let eligible_isolated_js_ffi = !options.static_core
        && !crate::strict_check::is_js_target(active_target)
        && non_js_reachable.as_ref().is_some_and(|set| !set.contains(&id))
        && crate::strict_check::schema_declares_js_ffi_feature(entry.schema.as_ref());
      let effective_target = if eligible_isolated_js_ffi {
        Some(
          declared_target
            .filter(|t| matches!(t, SnapshotTarget::Browser | SnapshotTarget::Node))
            .unwrap_or(SnapshotTarget::Browser),
        )
      } else {
        active_target
      };
      if !options.static_core
        && let Some(target) = effective_target
        && let Some(expected) = declared_target
        && expected != target
      {
        diagnostics.push(json!({
          "code": "E_JS_FFI_TARGET_MISMATCH",
          "phase": "target",
          "severity": "error",
          "definition": id,
          "message": format!("Definition `{id}` requires `{}` target, but entry `{}` targets `{}`.", expected.as_str(), snapshot.active_entry_name(), target.as_str()),
        }));
        prepared.push(PreparedDefinition {
          id,
          namespace,
          definition,
          kind,
          declared_target,
          rejected: true,
          runtime_intrinsic: false,
        });
        continue;
      }

      let runtime_intrinsic = is_core_runtime_intrinsic(&namespace, &definition, entry);
      prepared.push(PreparedDefinition {
        id,
        namespace,
        definition,
        kind,
        declared_target,
        rejected: false,
        runtime_intrinsic,
      });
    }
  }

  // Validate the complete selected scope before any selected definition is
  // preprocessed. A partial run could otherwise make a target-invalid report
  // look as though some of its public surface had been checked successfully.
  let preflight_ready =
    selection_complete && (options.static_core || active_target.is_some()) && prepared.iter().all(|row| !row.rejected);

  let mut ordered_nodes = Vec::<String>::new();
  let mut isolated_js_ffi_defs = HashSet::<String>::new();
  if preflight_ready && let Some(non_js_set) = non_js_reachable.as_ref() {
    let selected_roots: Vec<(String, String)> = prepared
      .iter()
      .filter(|row| !row.runtime_intrinsic)
      .map(|row| (row.namespace.clone(), row.definition.clone()))
      .collect();
    if !selected_roots.is_empty() {
      let (_, components) = crate::strict_check::build_graph_for_roots(&selected_roots, include_core, None)?;
      for mut component in components {
        for fqn in &component {
          if crate::strict_check::is_isolated_js_ffi_definition(fqn, non_js_set) {
            isolated_js_ffi_defs.insert(fqn.clone());
          }
        }
        if component.len() > 1 && component.iter().any(|fqn| isolated_js_ffi_defs.contains(fqn)) {
          component.sort_by_key(|fqn| !isolated_js_ffi_defs.contains(fqn));
        }
        ordered_nodes.extend(component);
      }
    }
  }
  let has_isolated_js_ffi = !isolated_js_ffi_defs.is_empty();

  let prepared_index_by_id = prepared
    .iter()
    .enumerate()
    .map(|(idx, row)| (row.id.clone(), idx))
    .collect::<HashMap<_, _>>();

  if preflight_ready && has_isolated_js_ffi {
    runner::preprocess::with_isolated_js_ffi_reuse(&isolated_js_ffi_defs, || {
      let mut statuses = vec![None; prepared.len()];
      for (idx, row) in prepared.iter().enumerate() {
        if row.runtime_intrinsic {
          statuses[idx] = Some("intrinsic");
        }
      }
      for fqn in &ordered_nodes {
        if let Some(&idx) = prepared_index_by_id.get(fqn) {
          if statuses[idx].is_some() {
            continue;
          }
          let row = &prepared[idx];
          let _js_scope = crate::strict_check::JsFfiCapabilityScope::enter_if_isolated(
            &row.namespace,
            &row.definition,
            &row.id,
            non_js_reachable.as_ref(),
            Some(active_feature_policy),
            None,
          );
          statuses[idx] = Some(check_definition(
            &row.namespace,
            &row.definition,
            &row.id,
            &warnings,
            &mut diagnostics,
          ));
        } else if isolated_js_ffi_defs.contains(fqn)
          && let Some((dep_ns, dep_def)) = fqn.split_once('/')
        {
          let _js_scope = crate::strict_check::JsFfiCapabilityScope::enter_if_isolated(
            dep_ns,
            dep_def,
            fqn,
            non_js_reachable.as_ref(),
            Some(active_feature_policy),
            None,
          );
          let warning_count = warnings.borrow().len();
          let outcome = runner::preprocess::ensure_ns_def_compiled(dep_ns, dep_def, &warnings, &CallStackList::default());
          runner::preprocess::drop_macro_owned_proof_warnings(&warnings, warning_count);
          if let Err(error) = outcome {
            diagnostics.push(error_diagnostic(&error, fqn));
            diagnostics.extend(error.warnings.iter().map(warning_diagnostic));
          }
        }
      }
      for (idx, row) in prepared.into_iter().enumerate() {
        let status = match statuses[idx] {
          Some(status) => status,
          None => {
            let _js_scope = crate::strict_check::JsFfiCapabilityScope::enter_if_isolated(
              &row.namespace,
              &row.definition,
              &row.id,
              non_js_reachable.as_ref(),
              Some(active_feature_policy),
              None,
            );
            check_definition(&row.namespace, &row.definition, &row.id, &warnings, &mut diagnostics)
          }
        };
        checked_definition_ids.push(row.id.clone());
        results.push(DefinitionResult {
          id: row.id,
          namespace: row.namespace,
          definition: row.definition,
          kind: row.kind,
          declared_target: row.declared_target,
          status,
        });
      }
    });
  } else {
    for row in prepared {
      if preflight_ready {
        let PreparedDefinition {
          id,
          namespace,
          definition,
          kind,
          declared_target,
          runtime_intrinsic,
          ..
        } = row;
        checked_definition_ids.push(id.clone());
        let status = if runtime_intrinsic {
          "intrinsic"
        } else {
          check_definition(&namespace, &definition, &id, &warnings, &mut diagnostics)
        };
        results.push(DefinitionResult {
          id,
          namespace,
          definition,
          kind,
          declared_target,
          status,
        });
      } else {
        results.push(DefinitionResult {
          id: row.id,
          namespace: row.namespace,
          definition: row.definition,
          kind: row.kind,
          declared_target: row.declared_target,
          status: if row.rejected { "rejected" } else { "not_checked" },
        });
      }
    }
  }

  // The default proof audit re-checks the definitions that passed the ordinary
  // check, so ordinary rejections keep their own diagnostics (#2121). Without
  // it, a passing public check could miss proof errors that the entry check
  // reports for the same definitions (#2506). It runs even when another
  // definition failed: an unrelated warning must not leave an unproven
  // definition counted as passed (#2591).
  if runner::preprocess::default_proof_enabled() && preflight_ready && results.iter().any(|row| row.status == "passed") {
    // The audit re-preprocesses the same definitions; macro output from it
    // repeats the ordinary pass, so it stays silent.
    let _silence = crate::ProgramOutputGuard::new(false, true);
    let audit_warnings = RefCell::new(Vec::new());
    // A cached callee reports "passed" for its own row although its warnings
    // were recorded through an earlier caller; it is not a passed definition.
    let warned_definitions = warnings
      .borrow()
      .iter()
      .map(LocatedWarning::as_json)
      .filter_map(|row| {
        Some((
          row["location"]["ns"].as_str()?.to_owned(),
          row["location"]["def"].as_str()?.to_owned(),
        ))
      })
      .collect::<HashSet<_>>();
    runner::preprocess::check_with_default_proof(&audit_warnings, || {
      runner::preprocess::with_isolated_js_ffi_reuse(&isolated_js_ffi_defs, || {
        let inside_warned_dependency = |diagnostic: &Value| {
          diagnostic["location"]["ns"]
            .as_str()
            .zip(diagnostic["location"]["def"].as_str())
            .is_some_and(|(ns, def)| warned_definitions.contains(&(ns.to_owned(), def.to_owned())))
        };
        let audit_row = |row: &mut DefinitionResult, diagnostics: &mut Vec<Value>| {
          if row.status != "passed" || warned_definitions.contains(&(row.namespace.clone(), row.definition.clone())) {
            return;
          }
          let mut row_diagnostics = Vec::new();
          let warning_count = audit_warnings.borrow().len();
          let status = {
            let _js_scope = crate::strict_check::JsFfiCapabilityScope::enter_if_isolated(
              &row.namespace,
              &row.definition,
              &row.id,
              non_js_reachable.as_ref(),
              Some(active_feature_policy),
              None,
            );
            check_definition(&row.namespace, &row.definition, &row.id, &audit_warnings, &mut row_diagnostics)
          };
          // Recompiling a dependency that already reported its own warnings
          // fails again inside it; that failure belongs to the dependency's row.
          if status == "failed" && row_diagnostics.iter().all(inside_warned_dependency) {
            return;
          }
          // Likewise, warnings replayed from such a dependency stay on its row.
          if status == "warning"
            && audit_warnings.borrow()[warning_count..]
              .iter()
              .all(|warning| inside_warned_dependency(&warning.as_json()))
          {
            return;
          }
          row.status = status;
          diagnostics.extend(row_diagnostics);
        };

        if has_isolated_js_ffi {
          let mut visited_indices = HashSet::new();
          for fqn in &ordered_nodes {
            if let Some(&idx) = prepared_index_by_id.get(fqn) {
              if visited_indices.insert(idx) {
                audit_row(&mut results[idx], &mut diagnostics);
              }
            } else if isolated_js_ffi_defs.contains(fqn)
              && let Some((dep_ns, dep_def)) = fqn.split_once('/')
              && !warned_definitions.contains(&(dep_ns.to_owned(), dep_def.to_owned()))
            {
              let _js_scope = crate::strict_check::JsFfiCapabilityScope::enter_if_isolated(
                dep_ns,
                dep_def,
                fqn,
                non_js_reachable.as_ref(),
                Some(active_feature_policy),
                None,
              );
              let warning_count = audit_warnings.borrow().len();
              let outcome = runner::preprocess::ensure_ns_def_compiled(dep_ns, dep_def, &audit_warnings, &CallStackList::default());
              runner::preprocess::drop_macro_owned_proof_warnings(&audit_warnings, warning_count);
              if let Err(error) = outcome {
                let diag = error_diagnostic(&error, fqn);
                if !inside_warned_dependency(&diag) {
                  diagnostics.push(diag);
                }
              }
            }
          }
          for (idx, row) in results.iter_mut().enumerate() {
            if visited_indices.insert(idx) {
              audit_row(row, &mut diagnostics);
            }
          }
        } else {
          for row in results.iter_mut() {
            audit_row(row, &mut diagnostics);
          }
        }
      });
    });
    // Re-checked dependencies repeat warnings the ordinary pass already recorded.
    let mut warnings = warnings.borrow_mut();
    for warning in audit_warnings.into_inner() {
      let location = warning.as_json();
      let in_warned = location["location"]["ns"]
        .as_str()
        .zip(location["location"]["def"].as_str())
        .is_some_and(|(ns, def)| warned_definitions.contains(&(ns.to_owned(), def.to_owned())));
      if !in_warned && !warnings.contains(&warning) {
        warnings.push(warning);
      }
    }
  }

  // Blocking advisories (`E_BROAD_TYPE`, `E_OPTION_ERASED_TO_NIL`,
  // `E_UNBOUND_TYPE_SLOT`) fail the selected definition that reports them. An
  // open type slot is reported at the dependency that declares it, but only
  // when a checked definition reaches it, so it fails the scoped check too.
  // So does an Option erased to nil: it is only reported while a checked
  // definition preprocesses it, and may sit on a macro in another namespace.
  let (blocking, advisories) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
  for advisory in advisories {
    runner::preprocess::push_advisory(advisory);
  }
  for advisory in &blocking {
    let mut diagnostic = warning_diagnostic(advisory);
    diagnostic["severity"] = json!("error");
    let location = (
      diagnostic["location"]["ns"].as_str().map(str::to_owned),
      diagnostic["location"]["def"].as_str().map(str::to_owned),
    );
    let row = results
      .iter_mut()
      .find(|row| Some(&row.namespace) == location.0.as_ref() && Some(&row.definition) == location.1.as_ref());
    let reached = matches!(
      advisory.code(),
      Some(
        snapshot::UNBOUND_TYPE_SLOT_ERROR
          | snapshot::OPTION_ERASED_ERROR
          | snapshot::OPTION_NIL_CHECK_ERROR
          | snapshot::LEGACY_NIL_USAGE_ERROR
          | snapshot::LEGACY_DYNAMIC_STYLE_ERROR
          | snapshot::RUNTIME_TYPE_PREDICATE_ERROR
          | snapshot::RUNTIME_TYPE_PREDICATE_WARNING
      )
    );
    match row {
      Some(row) => row.status = "failed",
      None if reached => {}
      None => continue,
    }
    if !diagnostics.contains(&diagnostic) {
      diagnostics.push(diagnostic);
    }
  }
  for warning in warnings.borrow().iter() {
    let diagnostic = warning_diagnostic(warning);
    if !diagnostics.contains(&diagnostic) {
      diagnostics.push(diagnostic);
    }
  }
  // A dependency may already have been compiled through an earlier root.
  // Its cached success does not erase warnings owned by its source definition.
  let warned_definitions = diagnostics
    .iter()
    .filter(|diagnostic| diagnostic["severity"] == "warning")
    .filter_map(|diagnostic| Some((diagnostic["location"]["ns"].as_str()?, diagnostic["location"]["def"].as_str()?)))
    .collect::<HashSet<_>>();
  for row in &mut results {
    if row.status == "passed" && warned_definitions.contains(&(row.namespace.as_str(), row.definition.as_str())) {
      row.status = "warning";
    }
  }
  let checked_count = checked_definition_ids.len();
  let passed_count = results.iter().filter(|row| row.status == "passed").count();
  let intrinsic_count = results.iter().filter(|row| row.status == "intrinsic").count();
  let complete = selection_complete && selected_count > 0 && checked_count == selected_count;
  let passed = complete && passed_count + intrinsic_count == selected_count && diagnostics.is_empty();
  if selected_count == 0 && diagnostics.is_empty() {
    diagnostics.push(json!({
      "code": "E_PUBLIC_CHECK_EMPTY_SCOPE",
      "phase": "selection",
      "severity": "error",
      "message": "The selected public namespace scope contains no definitions; zero coverage is not a successful check.",
    }));
  }
  let duration_ms = started.elapsed().as_secs_f64() * 1000.0;

  let target_label = if options.static_core {
    Some("static-core")
  } else {
    active_target.map(SnapshotTarget::as_str)
  };
  match options.format.as_str() {
    format @ ("json" | "edn") => {
      let envelope = json!({
        "schema_version": 1,
        "command": "analyze.check-public",
        "revision": revision,
        "data": {
          "entry": snapshot.active_entry_name(),
          "target": target_label,
          "filters": {
            "namespaces": requested_namespaces,
            "include_dependencies": options.deps,
            "summary_only": options.summary_only,
            "static_core": options.static_core,
          },
          "summary": {
            "definitions_selected": selected_count,
            "definitions_checked": checked_count,
            "definitions_passed": passed_count + intrinsic_count,
            "definitions_source_passed": passed_count,
            "definitions_intrinsic": intrinsic_count,
            "complete": complete,
            "passed": passed,
            "duration_ms": duration_ms,
          },
          "checked_definition_ids": checked_definition_ids,
          "definitions": if options.summary_only { Vec::new() } else { results.iter().map(result_json).collect::<Vec<_>>() },
        },
        "diagnostics": diagnostics,
      });
      if format == "edn" {
        println!("{}", crate::cli_handlers::format_json_value_as_edn(&envelope)?);
      } else {
        println!("{envelope}");
      }
    }
    "human" | "text" => {
      println!("Public definition check");
      println!("- entry: {}", snapshot.active_entry_name());
      println!("- target: {}", target_label.unwrap_or("missing"));
      println!(
        "- namespaces: {}",
        requested_namespaces.iter().cloned().collect::<Vec<_>>().join(", ")
      );
      println!("- revision: {revision}");
      println!("- coverage: {checked_count}/{selected_count} definitions checked");
      println!("- source definitions passed: {passed_count}; core runtime intrinsics: {intrinsic_count}");
      println!("- result: {} ({duration_ms:.3}ms)", if passed { "PASS" } else { "FAIL" });
      if !options.summary_only {
        for row in &results {
          println!("- [{}] {} ({})", row.status, row.id, row.kind);
        }
      }
      for diagnostic in &diagnostics {
        println!("- diagnostic: {}", diagnostic["message"].as_str().unwrap_or("unknown diagnostic"));
      }
    }
    _ => unreachable!("check-public output format was validated before analysis"),
  }

  if passed {
    Ok(())
  } else {
    Err(format!(
      "Public definition check failed: {checked_count}/{selected_count} definitions checked, {passed_count} passed, {intrinsic_count} core runtime intrinsics, {} diagnostic(s).",
      diagnostics.len()
    ))
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::sync::Arc;

  use calcit_core::calcit::{CalcitErrKind, CalcitErrProvenance, DYNAMIC_TYPE};
  use cirru_edn::{Edn, EdnTag};
  use cirru_parser::Cirru;

  fn entry_with_ffi(ffi: Option<Edn>) -> snapshot::CodeEntry {
    snapshot::CodeEntry {
      doc: String::new(),
      examples: vec![],
      tests: vec![],
      tags: HashSet::new(),
      code: Cirru::Leaf(Arc::from("placeholder")),
      schema: DYNAMIC_TYPE.clone(),
      ffi,
    }
  }

  #[test]
  fn only_exact_builtin_core_placeholders_skip_source_preprocessing() {
    let mut entry = entry_with_ffi(None);
    entry.tags.insert(EdnTag::new("builtin"));
    entry.code = Cirru::leaf("&runtime-implementation");
    assert!(is_core_runtime_intrinsic("calcit.core", "example", &entry));
    assert!(!is_core_runtime_intrinsic("app.main", "example", &entry));

    entry.code = Cirru::List(vec![Cirru::leaf("&runtime-implementation")]);
    assert!(is_core_runtime_intrinsic("calcit.core", "example", &entry));

    entry.code = Cirru::List(vec![
      Cirru::leaf("def"),
      Cirru::leaf("example"),
      Cirru::leaf("&runtime-implementation"),
    ]);
    assert!(is_core_runtime_intrinsic("calcit.core", "example", &entry));
    assert!(!is_core_runtime_intrinsic("calcit.core", "other", &entry));

    entry.code = Cirru::List(vec![
      Cirru::leaf("def"),
      Cirru::leaf("example"),
      Cirru::leaf("&runtime-implementation"),
      Cirru::leaf("unexpected"),
    ]);
    assert!(!is_core_runtime_intrinsic("calcit.core", "example", &entry));
    entry.code = Cirru::leaf("&runtime-implementation");
    entry.tags.clear();
    assert!(!is_core_runtime_intrinsic("calcit.core", "example", &entry));
  }

  #[test]
  fn parses_definition_targets_and_rejects_unknown_values() {
    let ffi = Edn::map_from_iter([(Edn::tag("target"), Edn::tag("browser"))]);
    assert_eq!(
      definition_target(&entry_with_ffi(Some(ffi))).unwrap(),
      Some(SnapshotTarget::Browser)
    );

    let ffi = Edn::map_from_iter([(Edn::tag("target"), Edn::tag("desktop"))]);
    assert!(definition_target(&entry_with_ffi(Some(ffi))).is_err());
    assert!(definition_target(&entry_with_ffi(Some(Edn::str("browser")))).is_err());

    let malformed_key = Edn::map_from_iter([(Edn::str("target"), Edn::tag("browser"))]);
    assert!(definition_target(&entry_with_ffi(Some(malformed_key))).is_err());
    assert_eq!(definition_target(&entry_with_ffi(None)).unwrap(), None);
  }

  #[test]
  fn serializes_bounded_dynamic_provenance() {
    let mut error = CalcitErr::use_str(CalcitErrKind::Type, "erased relation");
    error.code = Some("E_ERASED_GENERIC_RELATION".to_owned());
    *error.provenance = vec![CalcitErrProvenance {
      kind: "typed-operation".to_owned(),
      operation: "calcit.core/get".to_owned(),
      definition: Some("app.main/consume".to_owned()),
      path: Some("code@3.2".to_owned()),
      r#type: "Map<Tag,Dynamic>".to_owned(),
      output_type: "Option<Dynamic>".to_owned(),
      flow: "Map value -> get return Option<Dynamic> -> generic consumer argument".to_owned(),
      migration: "Give the map value a concrete schema.".to_owned(),
    }];

    let diagnostic = error_diagnostic(&error, "app.main/consume");
    let provenance = diagnostic["provenance"].as_array().expect("provenance array");
    assert_eq!(provenance.len(), 1);
    assert_eq!(provenance[0]["definition"], "app.main/consume");
    assert_eq!(provenance[0]["path"], "code@3.2");
    assert_eq!(provenance[0]["type"], "Map<Tag,Dynamic>");
  }
}
