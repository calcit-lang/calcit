use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use calcit_core::ProgramEntries;
use calcit_core::calcit::LocatedWarning;
use calcit_core::call_stack::CallStackList;
use calcit_core::program;
use calcit_core::runner;
use calcit_core::snapshot::{self, SnapshotTarget};

use super::checker::{JsIsolationContext, apply_broad_type_errors, merge_definition_result, push_unique_warning, run_graph_pass};
use super::graph::{build_graph_for_roots, strongly_connected_components, transitive_nodes_from};
use super::reachability::{
  AllDefsScope, collect_isolated_fallback_js_targets, collect_schema_declared_targets, is_js_target, is_non_js_entry,
  push_unique_target, schema_declares_js_ffi_feature,
};
use super::types::{DefinitionGraph, DefinitionResult, EntryCheckContext, EntryContextGuard};

fn find_entry_with_target(entry_contexts: &[EntryCheckContext], target: SnapshotTarget) -> Option<usize> {
  entry_contexts.iter().position(|ctx| ctx.target == Some(target))
}

fn assign_unwired_entry_owner(
  ns: &str,
  def: &str,
  scope: &AllDefsScope,
  ns_entry_targets: &HashMap<String, Vec<SnapshotTarget>>,
  ns_entry_indices: &HashMap<String, BTreeSet<usize>>,
  unwired_graph: &DefinitionGraph,
) -> usize {
  let fqn = format!("{ns}/{def}");

  let declares_js_ffi =
    !runner::preprocess::static_core_mode() && schema_declares_js_ffi_feature(program::lookup_def_schema(ns, def).as_ref());
  let own_declared_target = scope.declared_targets.get(&fqn).copied();

  let mut referenced_targets = Vec::new();
  for node in transitive_nodes_from(&fqn, unwired_graph) {
    if let Some(&target) = scope.declared_targets.get(&node) {
      push_unique_target(&mut referenced_targets, target);
    }
    if let Some((node_ns, node_def)) = node.rsplit_once('/') {
      let schema = program::lookup_def_schema(node_ns, node_def);
      collect_schema_declared_targets(node_ns, schema.as_ref(), &scope.declared_targets, &mut referenced_targets);
    }
  }

  // 1. Own declared `:ffi :target` on the definition itself.
  if let Some(target) = own_declared_target {
    if let Some(idx) = find_entry_with_target(&scope.entry_contexts, target) {
      return idx;
    }
    // When an isolated `:js-ffi` adapter declares a specific JS target (e.g. `:node`)
    // that has no matching entry, route it to a non-JS entry (if any) so `JsFfiCapabilityScope`
    // checks it under its declared target rather than a conflicting JS entry (#3260).
    if declares_js_ffi
      && is_js_target(Some(target))
      && let Some(idx) = scope.entry_contexts.iter().position(|ctx| is_non_js_entry(ctx.target, ctx.mode))
    {
      return idx;
    }
  }

  // 2. Exclusive namespace owner: all reached definitions in `ns` share one target.
  // An unwired `:features :js-ffi` adapter in a cross-target namespace is not owned by a
  // non-JS target, nor by a conflicting JS target when an unambiguous target has no entry (#3260).
  let unambiguous_unmatched_js_ref = declares_js_ffi
    && referenced_targets.len() == 1
    && is_js_target(Some(referenced_targets[0]))
    && find_entry_with_target(&scope.entry_contexts, referenced_targets[0]).is_none();
  if let Some(targets) = ns_entry_targets.get(ns)
    && targets.len() == 1
    && let Some(&target) = targets.first()
    && (!declares_js_ffi || is_js_target(Some(target)))
    && own_declared_target.is_none_or(|decl| decl == target)
    && !(unambiguous_unmatched_js_ref && referenced_targets[0] != target)
  {
    if let Some(indices) = ns_entry_indices.get(ns)
      && let Some(&idx) = indices.iter().find(|&&idx| scope.entry_contexts[idx].target == Some(target))
    {
      return idx;
    }
    if let Some(idx) = find_entry_with_target(&scope.entry_contexts, target) {
      return idx;
    }
  }

  // 3. Unambiguous `:ffi :target` referenced by the definition's transitive call
  // graph or schemas. Conflicting targets (len > 1) fall back to the selected entry
  // so `E_TARGET_MISMATCH` is still reported.
  if referenced_targets.len() == 1
    && let Some(&target) = referenced_targets.first()
  {
    if let Some(idx) = find_entry_with_target(&scope.entry_contexts, target) {
      return idx;
    }
    if declares_js_ffi
      && is_js_target(Some(target))
      && let Some(idx) = scope.entry_contexts.iter().position(|ctx| is_non_js_entry(ctx.target, ctx.mode))
    {
      return idx;
    }
  }

  // 4. Unwired `:features :js-ffi` adapter without a target constraint prefers a JS entry (#3260).
  if declares_js_ffi
    && own_declared_target.is_none()
    && referenced_targets.is_empty()
    && let Some(idx) = scope.entry_contexts.iter().position(|ctx| is_js_target(ctx.target))
  {
    return idx;
  }

  // 5. Default fallback: selected entry.
  0
}

pub(super) struct MultiEntryCheckOutcome {
  pub(super) entries: Vec<String>,
  pub(super) results: Vec<DefinitionResult>,
  pub(super) advisories: Vec<LocatedWarning>,
}

pub(super) fn run_multi_entry_all_defs(scope: &AllDefsScope) -> Result<MultiEntryCheckOutcome, String> {
  let include_core = scope.roots.iter().any(|(ns, _)| calcit_core::calcit::is_bundled_core_ns(ns));
  let entry_count = scope.entry_contexts.len();

  // Collect each entry's reachable closure so every definition reached by an
  // entry is checked under that entry's own target, type slots, and policy.
  let mut entry_roots: Vec<Vec<(String, String)>> = vec![Vec::new(); entry_count];
  let mut reached_definitions = HashSet::<String>::new();
  let mut ns_entry_targets = HashMap::<String, Vec<SnapshotTarget>>::new();
  let mut ns_entry_indices = HashMap::<String, BTreeSet<usize>>::new();

  for (idx, ctx) in scope.entry_contexts.iter().enumerate() {
    let mut roots = Vec::new();
    for (ns, def) in [(&ctx.init_ns, &ctx.init_def), (&ctx.reload_ns, &ctx.reload_def)] {
      let pair = (ns.clone(), def.clone());
      if !roots.contains(&pair) {
        roots.push(pair);
      }
    }
    if roots.is_empty() {
      continue;
    }
    let (graph, _) = build_graph_for_roots(&roots, include_core, Some(&scope.intrinsics))?;
    for fqn in graph.keys() {
      reached_definitions.insert(fqn.clone());
      if let Some((ns, _)) = fqn.rsplit_once('/')
        && scope.project_namespaces.contains(ns)
      {
        ns_entry_indices.entry(ns.to_owned()).or_default().insert(idx);
        if let Some(target) = ctx.target {
          push_unique_target(ns_entry_targets.entry(ns.to_owned()).or_default(), target);
        }
      }
    }
    if is_non_js_entry(ctx.target, ctx.mode)
      && let Some(entry_set) = scope.non_js_reachability.as_ref().and_then(|r| r.by_entry.get(&ctx.name))
    {
      let mut extra_fqns = entry_set.iter().collect::<Vec<_>>();
      extra_fqns.sort();
      for fqn in extra_fqns {
        reached_definitions.insert(fqn.clone());
        if let Some((ns, _)) = fqn.rsplit_once('/')
          && scope.project_namespaces.contains(ns)
        {
          ns_entry_indices.entry(ns.to_owned()).or_default().insert(idx);
          if let Some(target) = ctx.target {
            push_unique_target(ns_entry_targets.entry(ns.to_owned()).or_default(), target);
          }
        }
        if !graph.contains_key(fqn)
          && let Some((ns, def)) = fqn.split_once('/')
        {
          let pair = (ns.to_owned(), def.to_owned());
          if !roots.contains(&pair) {
            roots.push(pair);
          }
        }
      }
    }
    entry_roots[idx] = roots;
  }

  // Assign unwired project definitions to their true entry context using a
  // single full graph so transitive target discovery is order-independent.
  let unwired_roots = scope
    .roots
    .iter()
    .filter(|(ns, def)| !reached_definitions.contains(&format!("{ns}/{def}")))
    .cloned()
    .collect::<Vec<_>>();
  if !unwired_roots.is_empty() {
    let (unwired_graph, _) = build_graph_for_roots(&unwired_roots, include_core, Some(&scope.intrinsics))?;
    for (ns, def) in &unwired_roots {
      let owner = assign_unwired_entry_owner(ns, def, scope, &ns_entry_targets, &ns_entry_indices, &unwired_graph);
      let pair = (ns.clone(), def.clone());
      if !entry_roots[owner].contains(&pair) {
        entry_roots[owner].push(pair);
      }
    }
  }

  // Drain snapshot-level advisories (e.g. bare broad types) before per-entry passes.
  let (snapshot_broad_errors, initial_advisories) =
    runner::preprocess::split_blocking_advisories(runner::preprocess::take_advisories());
  let mut all_advisories = Vec::new();
  for advisory in initial_advisories {
    push_unique_warning(&mut all_advisories, advisory);
  }

  let _context_guard = EntryContextGuard::capture(&scope.entry_contexts[0].feature_policy);
  let mut merged_results = BTreeMap::<String, DefinitionResult>::new();
  let mut union_graph = DefinitionGraph::new();
  let mut checked_entries = Vec::<String>::new();

  for (idx, ctx) in scope.entry_contexts.iter().enumerate() {
    if entry_roots[idx].is_empty() {
      continue;
    }
    for entry_fn in [&ctx.init_fn, &ctx.reload_fn] {
      if !checked_entries.contains(entry_fn) {
        checked_entries.push(entry_fn.clone());
      }
    }
    let (entry_graph, entry_components) = build_graph_for_roots(&entry_roots[idx], include_core, Some(&scope.intrinsics))?;
    for (node, deps) in &entry_graph {
      union_graph.entry(node.clone()).or_default().extend(deps.iter().cloned());
    }

    program::configure_entry_target(ctx.target);
    program::configure_entry_feature_policy(&ctx.feature_policy);
    calcit_core::calcit::configure_entry_type_slots(&ctx.type_slots)
      .map_err(|message| format!("entries.{}.type-slots: {message}", ctx.name))?;

    let isolation = scope.non_js_reachability.as_ref().map(|reachability| JsIsolationContext {
      non_js_reachable: &reachability.all_non_js,
      base_feature_policy: &ctx.feature_policy,
      declared_targets: Some(&scope.declared_targets),
    });
    let (mut entry_results, entry_broad_errors, entry_advisories) =
      runner::preprocess::with_restored_compiled_program(|| run_graph_pass(&entry_graph, &entry_components, isolation));
    apply_broad_type_errors(&entry_graph, &entry_components, &mut entry_results, &entry_broad_errors);
    for advisory in entry_advisories {
      push_unique_warning(&mut all_advisories, advisory);
    }
    for result in entry_results {
      match merged_results.get_mut(&result.definition) {
        Some(existing) => merge_definition_result(existing, result),
        None => {
          merged_results.insert(result.definition.clone(), result);
        }
      }
    }
  }

  let union_components = strongly_connected_components(&union_graph);
  let mut results = Vec::with_capacity(merged_results.len());
  for component in &union_components {
    for definition in component {
      if let Some(result) = merged_results.remove(definition) {
        results.push(result);
      }
    }
  }
  results.extend(merged_results.into_values());

  apply_broad_type_errors(&union_graph, &union_components, &mut results, &snapshot_broad_errors);

  Ok(MultiEntryCheckOutcome {
    entries: checked_entries,
    results,
    advisories: all_advisories,
  })
}

/// Preprocess all definitions in `target_namespaces` for `calcit analyze typed-ir`,
/// invoking `on_entry` once per entry context while that entry's target, feature policy,
/// and type-slots are active. Shared definitions reached by multiple entries are checked
/// under every entry that reaches them.
pub(crate) fn for_each_typed_ir_entry_context<F>(
  snapshot: &snapshot::Snapshot,
  project_namespaces: &HashSet<String>,
  target_namespaces: &BTreeSet<String>,
  mut on_entry: F,
) -> Result<(), String>
where
  F: FnMut(&BTreeSet<(String, String)>) -> Result<(), String>,
{
  let active = snapshot.active_entry()?;
  let (init_ns, init_def) = calcit_core::util::string::extract_ns_def(&active.init_fn)?;
  let (reload_ns, reload_def) = calcit_core::util::string::extract_ns_def(&active.reload_fn)?;
  let selected_entries = ProgramEntries {
    init_fn: Arc::from(active.init_fn.as_str()),
    init_ns: Arc::from(init_ns.as_str()),
    init_def: Arc::from(init_def.as_str()),
    reload_fn: Arc::from(active.reload_fn.as_str()),
    reload_ns: Arc::from(reload_ns.as_str()),
    reload_def: Arc::from(reload_def.as_str()),
  };
  let scope = AllDefsScope::from_snapshot(snapshot, project_namespaces, &selected_entries)?;

  let mut target_defs = Vec::new();
  for ns in target_namespaces {
    if let Some(file) = snapshot.files.get(ns) {
      let mut def_names: Vec<&String> = file.defs.keys().collect();
      def_names.sort();
      for def_name in def_names {
        let fqn = format!("{ns}/{def_name}");
        if !scope.intrinsics.contains(&fqn) {
          target_defs.push((ns.clone(), def_name.clone()));
        }
      }
    }
  }
  if target_defs.is_empty() {
    return Ok(());
  }

  let fallback_js_targets = match &scope.non_js_reachability {
    Some(reachability) => collect_isolated_fallback_js_targets(snapshot, &reachability.all_non_js)?,
    None => HashMap::new(),
  };

  let warnings: RefCell<Vec<LocatedWarning>> = RefCell::new(Vec::new());
  let call_stack = CallStackList::default();

  if scope.has_multiple_targets() || scope.entry_contexts.len() > 1 {
    let include_core = scope.roots.iter().any(|(ns, _)| calcit_core::calcit::is_bundled_core_ns(ns));
    let entry_count = scope.entry_contexts.len();
    let mut reached_definitions = HashSet::<String>::new();
    let mut entry_reached: Vec<HashSet<String>> = vec![HashSet::new(); entry_count];
    let mut ns_entry_targets = HashMap::<String, Vec<SnapshotTarget>>::new();
    let mut ns_entry_indices = HashMap::<String, BTreeSet<usize>>::new();

    for (idx, ctx) in scope.entry_contexts.iter().enumerate() {
      let mut roots = Vec::new();
      for (ns, def) in [(&ctx.init_ns, &ctx.init_def), (&ctx.reload_ns, &ctx.reload_def)] {
        let pair = (ns.clone(), def.clone());
        if !roots.contains(&pair) {
          roots.push(pair);
        }
      }
      if roots.is_empty() {
        continue;
      }
      let (graph, _) = build_graph_for_roots(&roots, include_core, Some(&scope.intrinsics))?;
      for fqn in graph.keys() {
        reached_definitions.insert(fqn.clone());
        entry_reached[idx].insert(fqn.clone());
        if let Some((ns, _)) = fqn.rsplit_once('/')
          && scope.project_namespaces.contains(ns)
        {
          ns_entry_indices.entry(ns.to_owned()).or_default().insert(idx);
          if let Some(target) = ctx.target {
            push_unique_target(ns_entry_targets.entry(ns.to_owned()).or_default(), target);
          }
        }
      }
      if is_non_js_entry(ctx.target, ctx.mode)
        && let Some(entry_set) = scope.non_js_reachability.as_ref().and_then(|r| r.by_entry.get(&ctx.name))
      {
        let mut extra_fqns = entry_set.iter().collect::<Vec<_>>();
        extra_fqns.sort();
        for fqn in extra_fqns {
          reached_definitions.insert(fqn.clone());
          entry_reached[idx].insert(fqn.clone());
          if let Some((ns, _)) = fqn.rsplit_once('/')
            && scope.project_namespaces.contains(ns)
          {
            ns_entry_indices.entry(ns.to_owned()).or_default().insert(idx);
            if let Some(target) = ctx.target {
              push_unique_target(ns_entry_targets.entry(ns.to_owned()).or_default(), target);
            }
          }
        }
      }
    }

    let unwired_roots = scope
      .roots
      .iter()
      .filter(|(ns, def)| !reached_definitions.contains(&format!("{ns}/{def}")))
      .cloned()
      .collect::<Vec<_>>();
    let unwired_graph = if unwired_roots.is_empty() {
      DefinitionGraph::new()
    } else {
      build_graph_for_roots(&unwired_roots, include_core, Some(&scope.intrinsics))?.0
    };

    let mut owned_defs: Vec<BTreeSet<(String, String)>> = vec![BTreeSet::new(); entry_count];
    for (ns, def) in target_defs {
      let fqn = format!("{ns}/{def}");
      let mut matched_any = false;
      for (idx, reached) in entry_reached.iter().enumerate() {
        if reached.contains(&fqn) {
          owned_defs[idx].insert((ns.clone(), def.clone()));
          matched_any = true;
        }
      }
      if !matched_any {
        let owner = assign_unwired_entry_owner(&ns, &def, &scope, &ns_entry_targets, &ns_entry_indices, &unwired_graph);
        owned_defs[owner].insert((ns, def));
      }
    }

    let _context_guard = EntryContextGuard::capture(&scope.entry_contexts[0].feature_policy);
    for (idx, ctx) in scope.entry_contexts.iter().enumerate() {
      if owned_defs[idx].is_empty() {
        continue;
      }
      program::configure_entry_target(ctx.target);
      program::configure_entry_feature_policy(&ctx.feature_policy);
      calcit_core::calcit::configure_entry_type_slots(&ctx.type_slots)
        .map_err(|message| format!("entries.{}.type-slots: {message}", ctx.name))?;

      let isolated_scope = if !runner::preprocess::static_core_mode()
        && !is_js_target(ctx.target)
        && let Some(reachability) = &scope.non_js_reachability
      {
        Some(runner::preprocess::IsolatedJsFfiScopeConfig {
          base_target: ctx.target,
          base_feature_policy: ctx.feature_policy.clone(),
          non_js_reachable: reachability.all_non_js.clone(),
          fallback_js_targets: fallback_js_targets.clone(),
        })
      } else {
        None
      };

      let entry_defs = &owned_defs[idx];
      runner::preprocess::with_restored_compiled_program(|| -> Result<(), String> {
        runner::preprocess::with_isolated_js_ffi_scope(isolated_scope, || -> Result<(), String> {
          for (ns, def_name) in entry_defs {
            runner::preprocess::ensure_ns_def_compiled(ns, def_name, &warnings, &call_stack)
              .map_err(|failure| format!("Failed to preprocess `{ns}/{def_name}`: {}", failure.msg))?;
          }
          Ok(())
        })?;
        on_entry(entry_defs)
      })?;
    }
    Ok(())
  } else {
    let base_target = program::active_entry_target();
    let base_policy = scope
      .entry_contexts
      .first()
      .map(|ctx| ctx.feature_policy.clone())
      .unwrap_or_default();
    let isolated_scope = if !runner::preprocess::static_core_mode()
      && !is_js_target(base_target)
      && let Some(reachability) = &scope.non_js_reachability
    {
      Some(runner::preprocess::IsolatedJsFfiScopeConfig {
        base_target,
        base_feature_policy: base_policy,
        non_js_reachable: reachability.all_non_js.clone(),
        fallback_js_targets,
      })
    } else {
      None
    };

    let all_defs: BTreeSet<(String, String)> = target_defs.into_iter().collect();
    runner::preprocess::with_isolated_js_ffi_scope(isolated_scope, || -> Result<(), String> {
      for (ns, def_name) in &all_defs {
        runner::preprocess::ensure_ns_def_compiled(ns, def_name, &warnings, &call_stack)
          .map_err(|failure| format!("Failed to preprocess `{ns}/{def_name}`: {}", failure.msg))?;
      }
      Ok(())
    })?;
    on_entry(&all_defs)
  }
}
