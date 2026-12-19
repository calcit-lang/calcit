use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::Calcit;

use super::*;

#[derive(Debug, Clone)]
pub(super) struct SnapshotFillTask {
  ns: Arc<str>,
  def: Arc<str>,
  source_backed: bool,
  referenced_by_compiled: bool,
  runtime_value: Option<Calcit>,
}

pub(super) fn collect_snapshot_fill_tasks(compiled: &CompiledProgram) -> Vec<SnapshotFillTask> {
  let program_code = PROGRAM_CODE_DATA.read().expect("read program code");
  let program_def_ids = PROGRAM_DEF_ID_INDEX.read().expect("read program def id index");
  let runtime = PROGRAM_RUNTIME_DATA_STATE.read().expect("read runtime data");
  let mut referenced_def_ids: HashSet<DefId> = HashSet::new();
  for file in compiled.values() {
    for compiled_def in file.defs.values() {
      referenced_def_ids.extend(compiled_def.deps.iter().copied());
    }
  }

  let mut tasks = vec![];

  for (ns, defs) in &program_def_ids.by_ns {
    let existing_defs = compiled.get(ns).map(|file| &file.defs);
    let source_file = program_code.get(ns.as_ref());

    for (def, def_id) in defs {
      if existing_defs.is_some_and(|defs| defs.contains_key(def.as_ref())) {
        continue;
      }

      let source_backed = source_file.is_some_and(|data| data.defs.contains_key(def.as_ref()));
      let referenced_by_compiled = referenced_def_ids.contains(def_id);
      let runtime_value = runtime.get(def_id.0 as usize).and_then(|cell| match cell {
        RuntimeCell::Ready(value) => Some(value.to_owned()),
        _ => None,
      });

      if !source_backed && (!referenced_by_compiled || runtime_value.is_none()) {
        continue;
      }

      tasks.push(SnapshotFillTask {
        ns: ns.to_owned(),
        def: def.to_owned(),
        source_backed,
        referenced_by_compiled,
        runtime_value,
      });
    }
  }

  tasks.sort_by(|a, b| a.ns.cmp(&b.ns).then_with(|| a.def.cmp(&b.def)));

  tasks
}

pub(super) fn build_snapshot_fill_compiled_def(task: SnapshotFillTask) -> Option<CompiledDef> {
  if task.source_backed {
    return ensure_source_backed_compiled_def_for_snapshot(task.ns.as_ref(), task.def.as_ref());
  }

  if !task.source_backed
    && task.referenced_by_compiled
    && task.runtime_value.is_some()
    && let Some(runtime_value) = task.runtime_value
  {
    return build_runtime_only_snapshot_fallback_compiled_def(task.ns.as_ref(), task.def.as_ref(), runtime_value);
  }

  None
}

pub fn clone_compiled_program_snapshot() -> Result<CompiledProgram, String> {
  let mut compiled: CompiledProgram = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data").to_owned();
  let tasks = collect_snapshot_fill_tasks(&compiled);

  let mut built_any = false;
  for task in tasks {
    let ns = task.ns.clone();
    let def = task.def.clone();
    if let Some(compiled_def) = build_snapshot_fill_compiled_def(task) {
      let compiled_file = compiled.entry(ns).or_insert_with(|| CompiledFileData { defs: HashMap::new() });
      compiled_file.defs.insert(def, compiled_def);
      built_any = true;
    }
  }

  // Filling an unused source definition can synthesize a nominal method
  // callable and compile further dependencies. Keep those actual compiled
  // definitions as well as snapshot-only fallbacks, before codegen freezes its view.
  if built_any {
    for (ns, file) in PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data").iter() {
      let compiled_file = compiled
        .entry(ns.clone())
        .or_insert_with(|| CompiledFileData { defs: HashMap::new() });
      compiled_file
        .defs
        .extend(file.defs.iter().map(|(name, definition)| (name.clone(), definition.clone())));
    }
  }

  Ok(compiled)
}

/// Like [`clone_compiled_program_snapshot`], but only fills namespaces the
/// already compiled entries can reach: namespaces holding a compiled
/// definition, the namespaces they import (transitively), and `calcit.core`.
/// Dependency demo and test namespaces that no entry imports are left out,
/// so JS codegen neither compiles nor emits them. A reachable namespace is
/// still filled completely, and a namespace that filling compiles into
/// joins the scope the same way.
pub fn clone_reachable_compiled_program_snapshot() -> Result<CompiledProgram, String> {
  let mut compiled: CompiledProgram = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data").to_owned();
  let mut scope: HashSet<Arc<str>> = HashSet::new();
  let mut pending: Vec<Arc<str>> = compiled.keys().cloned().collect();
  pending.push(Arc::from(crate::calcit::CORE_NS));
  while !pending.is_empty() {
    extend_with_import_closure(&mut scope, pending);
    let tasks = collect_snapshot_fill_tasks(&compiled)
      .into_iter()
      // A runtime-only definition referenced by compiled code is kept
      // wherever it lives, as the full snapshot does.
      .filter(|task| task.referenced_by_compiled || scope.contains(&task.ns));
    let mut built_any = false;
    for task in tasks {
      let ns = task.ns.clone();
      let def = task.def.clone();
      if let Some(compiled_def) = build_snapshot_fill_compiled_def(task) {
        let compiled_file = compiled.entry(ns).or_insert_with(|| CompiledFileData { defs: HashMap::new() });
        compiled_file.defs.insert(def, compiled_def);
        built_any = true;
      }
    }
    // Filling can compile further dependencies; keep them, as the full
    // snapshot does, and fill their namespaces in the next round.
    if built_any {
      for (ns, file) in PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data").iter() {
        let compiled_file = compiled
          .entry(ns.clone())
          .or_insert_with(|| CompiledFileData { defs: HashMap::new() });
        for (name, definition) in &file.defs {
          compiled_file.defs.insert(name.clone(), definition.clone());
        }
      }
    }
    pending = compiled.keys().filter(|ns| !scope.contains(*ns)).cloned().collect();
    // Filling a sibling definition can introduce a typed codec's nominal
    // dependency without compiling that type. Follow these new edges too;
    // otherwise JS emits an import whose namespace never enters the snapshot.
    pending.extend(
      collect_snapshot_fill_tasks(&compiled)
        .into_iter()
        .filter(|task| task.referenced_by_compiled && !scope.contains(&task.ns))
        .map(|task| task.ns),
    );
  }
  Ok(compiled)
}

/// Add `roots` and every source namespace they import, transitively.
pub(super) fn extend_with_import_closure(scope: &mut HashSet<Arc<str>>, roots: Vec<Arc<str>>) {
  let program_code = PROGRAM_CODE_DATA.read().expect("read program code");
  let mut stack = roots;
  while let Some(ns) = stack.pop() {
    if !scope.insert(ns.clone()) {
      continue;
    }
    let Some(file) = program_code.get(&ns) else {
      continue;
    };
    for rule in file.import_map.values() {
      let target = match rule.as_ref() {
        ImportRule::NsAs(target) | ImportRule::NsReferDef(target, _) | ImportRule::NsDefault(target) => target,
      };
      if program_code.contains_key(target) && !scope.contains(target) {
        stack.push(target.clone());
      }
    }
  }
}

/// Clone only definitions that have already been preprocessed.
///
/// Unlike `clone_compiled_program_snapshot`, this does not materialize every
/// source definition. It is intended for read-only dependency queries after
/// callers have explicitly compiled their roots.
pub fn clone_existing_compiled_program() -> CompiledProgram {
  PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data").to_owned()
}

/// Clone only the already-compiled definitions needed to lower a bundled-core
/// synthetic test entry `(init_ns, init_def)`: the entry itself, its directly
/// referenced definitions (for signature/nominal lookup), and transitively
/// referenced non-core or synthesized `:impl-` callables.
///
/// Avoids cloning all 1,000+ bundled `calcit.core` definitions on every unit test.
pub fn clone_compiled_core_test_closure(init_ns: &str, init_def: &str) -> CompiledProgram {
  let state = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data");
  let mut result: CompiledProgram = HashMap::new();
  let mut expanded: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  let mut queue: Vec<(Arc<str>, Arc<str>)> = vec![(Arc::from(init_ns), Arc::from(init_def))];

  while let Some((ns, def)) = queue.pop() {
    if !expanded.insert((ns.clone(), def.clone())) {
      continue;
    }
    let Some(entry) = state.get(ns.as_ref()).and_then(|file| file.defs.get(def.as_ref())) else {
      continue;
    };
    result
      .entry(ns.clone())
      .or_insert_with(|| CompiledFileData { defs: HashMap::new() })
      .defs
      .entry(def.clone())
      .or_insert_with(|| entry.clone());

    if let Some(meta) = &entry.synthesized_impl
      && let Some(owner) = meta.impl_owner.as_deref()
      && let Some(type_cand) = owner.split(':').next()
      && let Some(owner_entry) = state.get(ns.as_ref()).and_then(|file| file.defs.get(type_cand))
    {
      result
        .entry(ns.clone())
        .or_insert_with(|| CompiledFileData { defs: HashMap::new() })
        .defs
        .entry(Arc::from(type_cand))
        .or_insert_with(|| owner_entry.clone());
    }

    let mut refs = Vec::new();
    collect_compiled_dep_keys(&entry.preprocessed_code, &mut refs);
    for (ref_ns, ref_def) in refs {
      let Some(ref_entry) = state.get(ref_ns.as_ref()).and_then(|file| file.defs.get(ref_def.as_ref())) else {
        continue;
      };
      result
        .entry(ref_ns.clone())
        .or_insert_with(|| CompiledFileData { defs: HashMap::new() })
        .defs
        .entry(ref_def.clone())
        .or_insert_with(|| ref_entry.clone());

      let should_recurse =
        !crate::calcit::is_bundled_core_ns(ref_ns.as_ref()) || ref_def.contains(":impl-") || ref_entry.synthesized_impl.is_some();
      if should_recurse {
        queue.push((ref_ns, ref_def));
      }
    }
  }

  result
}

/// Restore the compiled cache on drop unless the caller commits the new cache.
/// Uses an O(1) undo-log frame instead of deep-cloning the compiled program map.
/// Like other program-state mutations, this requires exclusive compiler ownership.
pub struct CompiledProgramCheckpoint {
  id: Option<u64>,
}

impl CompiledProgramCheckpoint {
  /// Keep the current cache instead of restoring the checkpoint on drop.
  /// If nested inside an outer checkpoint, transfers undo entries to the parent frame.
  pub fn commit(mut self) {
    if let Some(id) = self.id.take() {
      PROGRAM_COMPILED_DATA_STATE
        .write()
        .unwrap_or_else(|error| error.into_inner())
        .commit_checkpoint(id);
    }
  }
}

impl Drop for CompiledProgramCheckpoint {
  fn drop(&mut self) {
    if let Some(id) = self.id.take() {
      PROGRAM_COMPILED_DATA_STATE
        .write()
        .unwrap_or_else(|error| error.into_inner())
        .rollback_checkpoint(id);
    }
  }
}

pub fn checkpoint_compiled_program() -> CompiledProgramCheckpoint {
  let id = PROGRAM_COMPILED_DATA_STATE
    .write()
    .expect("push compiled program checkpoint")
    .push_checkpoint();
  CompiledProgramCheckpoint { id: Some(id) }
}

/// Snapshot the set of already-compiled non-bundled `(ns, def)` keys so
/// speculative snapshot filling can remove any newly compiled non-bundled
/// siblings without touching or cloning the bundled `calcit.core` cache.
pub fn snapshot_non_bundled_compiled_keys() -> HashSet<(Arc<str>, Arc<str>)> {
  let state = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data");
  let mut keys = HashSet::new();
  for (ns, file) in state.iter() {
    if crate::calcit::is_bundled_core_ns(ns.as_ref()) {
      continue;
    }
    for def in file.defs.keys() {
      keys.insert((ns.clone(), def.clone()));
    }
  }
  keys
}

/// Remove any non-bundled `(ns, def)` entries from `PROGRAM_COMPILED_DATA_STATE`
/// that were not present in `prior_keys`.
pub fn prune_new_non_bundled_compiled_keys(prior_keys: &HashSet<(Arc<str>, Arc<str>)>) {
  let mut state = PROGRAM_COMPILED_DATA_STATE.write().expect("write compiled program data");
  state.retain_defs(|ns, def, _| crate::calcit::is_bundled_core_ns(ns.as_ref()) || prior_keys.contains(&(ns.clone(), def.clone())));
}

/// Install one explicitly named source namespace for an isolated compiler test.
#[cfg(test)]
pub(crate) fn install_internal_source_namespace(ns: Arc<str>, file: ProgramFileData) -> Result<(), String> {
  let mut source = PROGRAM_CODE_DATA.write().map_err(|error| error.to_string())?;
  if source.contains_key(&ns) {
    return Err(format!("internal source namespace already exists: {ns}"));
  }
  clear_runtime_ns(&ns);
  remove_compiled_ns(&ns);
  for def in file.defs.keys() {
    let _ = register_program_def_id(&ns, def);
  }
  source.insert(ns, file);
  Ok(())
}

/// Remove a namespace installed by an internal isolated session.
#[cfg(test)]
pub(crate) fn remove_internal_source_namespace(ns: &str) {
  clear_runtime_ns(ns);
  PROGRAM_CODE_DATA.write().expect("write program code").remove(ns);
  remove_compiled_ns(ns);
}
