use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use calcit_core::calcit::{CalcitErr, LocatedWarning};
use calcit_core::call_stack::CallStackList;
use calcit_core::program;
use calcit_core::runner;
use calcit_core::snapshot::{FeaturePolicy, SnapshotTarget};

use super::graph::record_compiled_reachability;
use super::reachability::{is_isolated_js_ffi_definition, is_js_target, single_referenced_js_target};
use super::types::{CheckDiagnostic, DefinitionGraph, DefinitionResult};

#[derive(Clone, Copy)]
pub(super) struct JsIsolationContext<'a> {
  pub(super) non_js_reachable: &'a HashSet<String>,
  pub(super) base_feature_policy: &'a HashMap<String, FeaturePolicy>,
  pub(super) declared_targets: Option<&'a HashMap<String, SnapshotTarget>>,
}

fn status_rank(status: &str) -> u8 {
  match status {
    "failed" => 3,
    "cascaded" => 2,
    "blocked" => 1,
    _ => 0,
  }
}

pub(super) fn merge_definition_result(existing: &mut DefinitionResult, incoming: DefinitionResult) {
  let incoming_rank = status_rank(incoming.status);
  let existing_rank = status_rank(existing.status);

  for diagnostic in incoming.diagnostics {
    push_unique_diagnostic(&mut existing.diagnostics, diagnostic);
  }

  if incoming_rank > existing_rank {
    existing.status = incoming.status;
    if incoming.status == "blocked" {
      existing.blocked_by = incoming.blocked_by;
    } else {
      existing.blocked_by.clear();
    }
  } else if incoming_rank == existing_rank && existing.status == "blocked" {
    let mut blockers = existing.blocked_by.iter().cloned().collect::<BTreeSet<_>>();
    blockers.extend(incoming.blocked_by);
    existing.blocked_by = blockers.into_iter().collect();
  }
}

pub(super) fn push_unique_warning(warnings: &mut Vec<LocatedWarning>, warning: LocatedWarning) {
  let loc = warning.location();
  let duplicate = warnings.iter().any(|existing| {
    let existing_loc = existing.location();
    existing.code() == warning.code()
      && existing.message() == warning.message()
      && existing_loc.ns == loc.ns
      && existing_loc.def == loc.def
      && existing_loc.coord == loc.coord
  });
  if !duplicate {
    warnings.push(warning);
  }
}

pub(super) fn warning_diagnostic(warning: &LocatedWarning) -> CheckDiagnostic {
  let location = warning.location();
  CheckDiagnostic {
    severity: located_warning_severity(warning),
    code: warning.code().map(str::to_owned),
    message: warning.message().to_owned(),
    definition: format!("{}/{}", location.ns, location.def),
    path: location.coord.to_vec(),
    hint: warning.hint().map(str::to_owned),
    expected: warning.expected().map(str::to_owned),
    actual: warning.actual().map(str::to_owned),
    provenance: Vec::new(),
    snippet: None,
    caller: None,
    callee: None,
  }
}

/// Collected preprocessing diagnostics with an `E_` code (or an uncoded
/// `[Error]` message) block the check, so report them as errors; other
/// collected diagnostics keep warning severity.
fn located_warning_severity(warning: &LocatedWarning) -> &'static str {
  if warning
    .code()
    .map_or_else(|| warning.message().starts_with("[Error]"), |code| code.starts_with("E_"))
  {
    "error"
  } else {
    "warning"
  }
}

pub(super) fn advisory_diagnostic(advisory: &LocatedWarning) -> CheckDiagnostic {
  CheckDiagnostic {
    severity: "note",
    ..warning_diagnostic(advisory)
  }
}

pub(super) fn error_diagnostic(error: &CalcitErr, fallback: &str) -> CheckDiagnostic {
  let definition = error
    .location
    .as_ref()
    .map(|location| format!("{}/{}", location.ns, location.def))
    .unwrap_or_else(|| fallback.to_owned());
  let path = error.location.as_ref().map(|location| location.coord.to_vec()).unwrap_or_default();
  CheckDiagnostic {
    severity: "error",
    code: error.code.clone(),
    message: error.msg.clone(),
    definition,
    path,
    hint: error.hint.as_deref().map(str::to_owned),
    expected: error.provenance.first().map(|item| item.r#type.clone()),
    actual: error.provenance.first().map(|item| item.output_type.clone()),
    provenance: error.provenance.as_ref().clone(),
    snippet: None,
    caller: None,
    callee: None,
  }
}

pub(super) fn push_unique_diagnostic(diagnostics: &mut Vec<CheckDiagnostic>, diagnostic: CheckDiagnostic) {
  if !diagnostics.iter().any(|item| {
    item.severity == diagnostic.severity
      && item.code == diagnostic.code
      && item.message == diagnostic.message
      && item.definition == diagnostic.definition
      && item.path == diagnostic.path
  }) {
    diagnostics.push(diagnostic);
  }
}

pub(super) fn take_definition_outcome(
  definition: &str,
  confirmed: &mut BTreeMap<String, Vec<CheckDiagnostic>>,
  cascaded: &mut BTreeMap<String, Vec<CheckDiagnostic>>,
  blockers: &[String],
) -> (&'static str, Vec<String>, Vec<CheckDiagnostic>) {
  if let Some(mut diagnostics) = confirmed.remove(definition) {
    if let Some(extra) = cascaded.remove(definition) {
      for diagnostic in extra {
        push_unique_diagnostic(&mut diagnostics, diagnostic);
      }
    }
    ("failed", Vec::new(), diagnostics)
  } else if let Some(diagnostics) = cascaded.remove(definition) {
    ("cascaded", Vec::new(), diagnostics)
  } else if blockers.is_empty() {
    ("passed", Vec::new(), Vec::new())
  } else {
    ("blocked", blockers.to_vec(), Vec::new())
  }
}

fn check_definitions_inner(
  graph: &DefinitionGraph,
  components: &[Vec<String>],
  sort_isolated_first: Option<&HashSet<String>>,
  statuses: &mut BTreeMap<String, &'static str>,
  mut discover_reachable: Option<&mut HashSet<String>>,
) -> Vec<DefinitionResult> {
  let mut results = Vec::new();

  for component in components {
    let component_set = component.iter().cloned().collect::<HashSet<_>>();
    let external_blockers = component
      .iter()
      .flat_map(|definition| graph.get(definition).into_iter().flatten())
      .filter(|dependency| !component_set.contains(*dependency))
      .filter(|dependency| matches!(statuses.get(*dependency), Some(&"failed" | &"blocked" | &"cascaded")))
      .cloned()
      .collect::<BTreeSet<_>>()
      .into_iter()
      .collect::<Vec<_>>();
    if !external_blockers.is_empty() {
      for definition in component {
        statuses.insert(definition.clone(), "blocked");
        results.push(DefinitionResult {
          definition: definition.clone(),
          status: "blocked",
          blocked_by: external_blockers.clone(),
          diagnostics: Vec::new(),
        });
      }
      continue;
    }

    let mut confirmed = BTreeMap::<String, Vec<CheckDiagnostic>>::new();
    let mut cascaded = BTreeMap::<String, Vec<CheckDiagnostic>>::new();
    let mut ordered_component: Vec<&String> = component.iter().collect();
    if let Some(non_js_reachable) = sort_isolated_first
      && ordered_component.len() > 1
    {
      ordered_component.sort_by_key(|definition| !is_isolated_js_ffi_definition(definition, non_js_reachable));
    }

    for definition in ordered_component {
      let Some((ns, def)) = definition.split_once('/') else {
        cascaded.entry(definition.clone()).or_default().push(CheckDiagnostic {
          severity: "error",
          code: Some("E_CONFIG_INVALID".to_owned()),
          message: format!("Invalid qualified definition `{definition}`"),
          definition: definition.clone(),
          path: Vec::new(),
          hint: None,
          expected: None,
          actual: None,
          provenance: Vec::new(),
          snippet: None,
          caller: None,
          callee: None,
        });
        continue;
      };

      let warnings = RefCell::new(Vec::new());
      let outcome = runner::preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default());
      if let Some(reachable) = discover_reachable.as_deref_mut() {
        record_compiled_reachability(ns, def, reachable);
        if let Err(error) = &outcome
          && let Some(loc) = &error.location
        {
          reachable.insert(format!("{}/{}", loc.ns, loc.def));
        }
      }
      runner::preprocess::drop_macro_owned_proof_warnings(&warnings, 0);
      for diagnostic in warnings.borrow().iter().map(warning_diagnostic) {
        if component_set.contains(&diagnostic.definition) {
          push_unique_diagnostic(confirmed.entry(diagnostic.definition.clone()).or_default(), diagnostic);
        } else {
          push_unique_diagnostic(cascaded.entry(definition.clone()).or_default(), diagnostic);
        }
      }
      if let Err(error) = outcome {
        for diagnostic in error.warnings.iter().map(warning_diagnostic) {
          if component_set.contains(&diagnostic.definition) {
            push_unique_diagnostic(confirmed.entry(diagnostic.definition.clone()).or_default(), diagnostic);
          } else {
            push_unique_diagnostic(cascaded.entry(definition.clone()).or_default(), diagnostic);
          }
        }
        let owner = error.location.as_ref().map(|location| format!("{}/{}", location.ns, location.def));
        let diagnostic = error_diagnostic(&error, definition);
        if let Some(owner) = owner.filter(|owner| component_set.contains(owner)) {
          push_unique_diagnostic(confirmed.entry(owner).or_default(), diagnostic);
        } else {
          push_unique_diagnostic(cascaded.entry(definition.clone()).or_default(), diagnostic);
        }
      }
    }

    let blockers = confirmed
      .keys()
      .chain(cascaded.keys())
      .cloned()
      .collect::<BTreeSet<_>>()
      .into_iter()
      .collect::<Vec<_>>();
    for definition in component {
      let (status, blocked_by, diagnostics) = take_definition_outcome(definition, &mut confirmed, &mut cascaded, &blockers);
      statuses.insert(definition.clone(), status);
      results.push(DefinitionResult {
        definition: definition.clone(),
        status,
        blocked_by,
        diagnostics,
      });
    }
  }
  results
}

fn check_definitions(
  graph: &DefinitionGraph,
  components: &[Vec<String>],
  isolation: Option<JsIsolationContext<'_>>,
) -> (Vec<DefinitionResult>, Option<HashSet<String>>) {
  let Some(iso) = isolation.filter(|_| !runner::preprocess::static_core_mode() && !is_js_target(program::active_entry_target())) else {
    let mut statuses = BTreeMap::new();
    return (check_definitions_inner(graph, components, None, &mut statuses, None), None);
  };

  let mut reachable_components = Vec::new();
  let mut unreachable_components = Vec::new();
  for component in components {
    if component.iter().any(|definition| iso.non_js_reachable.contains(definition)) {
      reachable_components.push(component.clone());
    } else {
      unreachable_components.push(component.clone());
    }
  }

  let mut statuses = BTreeMap::new();
  let mut expanded_reachable = iso.non_js_reachable.clone();
  let reachable_results = check_definitions_inner(graph, &reachable_components, None, &mut statuses, Some(&mut expanded_reachable));
  let mut fallback_js_targets = HashMap::new();
  for definition in unreachable_components.iter().flatten() {
    if is_isolated_js_ffi_definition(definition, &expanded_reachable)
      && !iso.declared_targets.is_some_and(|dt| dt.contains_key(definition))
      && let Some(target) = single_referenced_js_target(definition, graph, iso.declared_targets)
    {
      fallback_js_targets.insert(definition.clone(), target);
    }
  }
  let scope_config = runner::preprocess::IsolatedJsFfiScopeConfig {
    base_target: program::active_entry_target(),
    base_feature_policy: iso.base_feature_policy.clone(),
    non_js_reachable: expanded_reachable.clone(),
    fallback_js_targets,
  };
  let unreachable_results = runner::preprocess::with_isolated_js_ffi_scope(Some(scope_config), || {
    check_definitions_inner(graph, &unreachable_components, Some(&expanded_reachable), &mut statuses, None)
  });

  let mut by_definition = reachable_results
    .into_iter()
    .chain(unreachable_results)
    .map(|result| (result.definition.clone(), result))
    .collect::<HashMap<_, _>>();
  let mut ordered = Vec::with_capacity(by_definition.len());
  for component in components {
    for definition in component {
      if let Some(result) = by_definition.remove(definition) {
        ordered.push(result);
      }
    }
  }
  (ordered, Some(expanded_reachable))
}

/// Marks passed definitions blocked when a definition they depend on failed
/// after the ordinary check, such as for a bare broad type (#2504).
/// `components` are in dependency order, so blocks propagate in one pass.
fn block_dependents_of_failed(graph: &DefinitionGraph, components: &[Vec<String>], results: &mut [DefinitionResult]) {
  let mut statuses = results
    .iter()
    .map(|result| (result.definition.clone(), result.status))
    .collect::<HashMap<_, _>>();
  for component in components {
    let component_set = component.iter().collect::<HashSet<_>>();
    let blockers = component
      .iter()
      .flat_map(|definition| graph.get(definition).into_iter().flatten())
      .filter(|dependency| !component_set.contains(dependency))
      .chain(component.iter())
      .filter(|dependency| matches!(statuses.get(*dependency), Some(&"failed" | &"blocked" | &"cascaded")))
      .cloned()
      .collect::<BTreeSet<_>>();
    if blockers.is_empty() {
      continue;
    }
    for definition in component {
      let Some(result) = results
        .iter_mut()
        .find(|result| &result.definition == definition && result.status == "passed")
      else {
        continue;
      };
      result.status = "blocked";
      result.blocked_by = blockers.iter().filter(|blocker| *blocker != definition).cloned().collect();
      statuses.insert(definition.clone(), "blocked");
    }
  }
}

pub(super) fn apply_broad_type_errors(
  graph: &DefinitionGraph,
  definitions: &[Vec<String>],
  results: &mut Vec<DefinitionResult>,
  broad_type_errors: &[LocatedWarning],
) {
  // Bare broad types (#2504) and Options erased to nil (#2124) are errors
  // since 0.36.0: they fail the definition that writes them, reachable or not.
  for error in broad_type_errors {
    let diagnostic = CheckDiagnostic {
      severity: "error",
      ..warning_diagnostic(error)
    };
    match results.iter_mut().find(|result| result.definition == diagnostic.definition) {
      Some(result) => {
        result.status = "failed";
        result.blocked_by.clear();
        push_unique_diagnostic(&mut result.diagnostics, diagnostic);
      }
      None => results.push(DefinitionResult {
        definition: diagnostic.definition.clone(),
        status: "failed",
        blocked_by: vec![],
        diagnostics: vec![diagnostic],
      }),
    }
  }
  if !broad_type_errors.is_empty() {
    block_dependents_of_failed(graph, definitions, results);
  }
}

/// Run the ordinary check + default proof audit on a single dependency graph
/// under the currently active entry context.
pub(super) fn run_graph_pass(
  graph: &DefinitionGraph,
  definitions: &[Vec<String>],
  isolation: Option<JsIsolationContext<'_>>,
) -> (Vec<DefinitionResult>, Vec<LocatedWarning>, Vec<LocatedWarning>) {
  let (mut results, expanded_reachable) = check_definitions(graph, definitions, isolation);
  let (broad_type_errors, advisories) = runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
  // The proof audit re-checks the components that passed the ordinary check,
  // so ordinary rejections keep their own diagnostics (#2121). It runs even
  // when another definition failed, so an unrelated warning cannot leave an
  // unproven definition counted as passed (#2591). One audit covers the
  // whole check, so shared dependencies are proved once.
  if runner::preprocess::default_proof_enabled() {
    let passed = results
      .iter()
      .filter(|result| result.status == "passed")
      .map(|result| result.definition.clone())
      .collect::<HashSet<_>>();
    // A passed definition never depends on a failed one (it would be blocked),
    // so these components are closed under their dependencies.
    let passed_components = definitions
      .iter()
      .filter(|component| component.iter().all(|definition| passed.contains(definition)))
      .cloned()
      .collect::<Vec<_>>();
    if !passed_components.is_empty() {
      let audit_isolation = isolation.map(|iso| JsIsolationContext {
        non_js_reachable: expanded_reachable.as_ref().unwrap_or(iso.non_js_reachable),
        base_feature_policy: iso.base_feature_policy,
        declared_targets: iso.declared_targets,
      });
      let mut audited = runner::preprocess::with_default_proof(|| check_definitions(graph, &passed_components, audit_isolation).0)
        .into_iter()
        .map(|result| (result.definition.clone(), result))
        .collect::<HashMap<_, _>>();
      for result in &mut results {
        if let Some(audited) = audited.remove(&result.definition) {
          *result = audited;
        }
      }
      // The audit re-preprocesses the same code; its advisories repeat the ordinary ones.
      drop(runner::preprocess::take_advisories());
    }
  }
  (results, broad_type_errors, advisories)
}
