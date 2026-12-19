use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_parser::Cirru;

use crate::calcit::data_shape::invalidate_field_write_shapes;
use crate::calcit::{self, Calcit};
use crate::snapshot;
use crate::util::string::extract_pkg_from_ns;

use super::*;

/// Apply an incremental change dictionary to the loaded program.
///
/// Every namespace and definition is validated and built before anything is
/// mutated, so an error leaves the whole program (code, runtime values and
/// compiled caches) exactly as it was.
pub fn apply_code_changes(changes: &snapshot::ChangesDict) -> Result<(), String> {
  snapshot::validate_incremental_macro_schemas(changes)?;
  let mut program_code = PROGRAM_CODE_DATA.write().expect("open program code");

  // Phase 1: build. Nothing global is touched here.
  let mut added_files: HashMap<Arc<str>, ProgramFileData> = HashMap::with_capacity(changes.added.len());
  for (ns, file) in &changes.added {
    added_files.insert(ns.to_owned(), extract_file_data(file, ns.to_owned())?);
  }
  let mut changed_files: Vec<(&Arc<str>, &snapshot::FileChangeInfo, ProgramFileData)> = Vec::with_capacity(changes.changed.len());
  for (ns, info) in &changes.changed {
    // Added namespaces are applied before removals, and removals before
    // changes, so a changed namespace sees an added file but not a removed one.
    let base = if changes.removed.contains(ns) {
      None
    } else {
      added_files.get(ns).or_else(|| program_code.get(ns))
    };
    let mut file = base.cloned().ok_or_else(|| format!("can not load ns: {ns}"))?;
    if let Some(v) = &info.ns {
      file.import_map = extract_import_map(v, ns)?;
    }
    for (def, change) in &info.added_defs {
      // Legacy `added-defs` code never inherited metadata, keep that behaviour.
      let entry = program_def_entry_from_change(change, None, ns, def)?;
      file.defs.insert(def.as_str().into(), entry);
    }
    for def in &info.removed_defs {
      file.defs.remove(def.as_str());
    }
    for (def, change) in &info.changed_defs {
      // `file` already reflects this message's additions and removals, so a
      // code-only change keeps just-added metadata and a removed definition
      // has none to keep.
      let entry = program_def_entry_from_change(change, file.defs.get(def.as_str()), ns, def)?;
      file.defs.insert(def.as_str().into(), entry);
    }
    changed_files.push((ns, info, file));
  }

  // Stage `(:impls …)` attachments on a copy so any attachment error rejects
  // the reload before live code, runtime values, or compiled caches are altered.
  let mut staged_program = program_code.clone();
  for (ns, file_info) in &added_files {
    staged_program.insert(ns.to_owned(), file_info.to_owned());
  }
  for ns in &changes.removed {
    staged_program.remove(ns);
  }
  for (ns, _, file) in &changed_files {
    staged_program.insert((*ns).to_owned(), file.to_owned());
  }
  validate_program_js_sources(&staged_program)?;
  let staged_attachments = impl_attach::stage_source_impls(&staged_program)?;

  // Phase 2: commit.
  // Slot-only references are absent from runtime dependency edges. Rebuild
  // consumers when source changes, including transitive representative aliases.
  if !calcit::entry_type_slots().is_empty() {
    // Invalidate ready values while the old dependency edges still exist.
    clear_runtime_caches_for_changes(changes, false)?;
    PROGRAM_COMPILED_DATA_STATE.write().expect("invalidate slot consumers").clear();
  }
  invalidate_field_write_shapes();
  crate::runner::macro_cache::clear_entries();
  for (ns, file_info) in added_files {
    for def in file_info.defs.keys() {
      let _ = register_program_def_id(&ns, def);
    }
    remove_compiled_ns(&ns);
    program_code.insert(ns, file_info);
  }
  for ns in &changes.removed {
    clear_runtime_ns(ns);
    program_code.remove(ns);
    remove_compiled_ns(ns);
  }
  for (ns, info, file) in changed_files {
    for def in info.added_defs.keys() {
      let _ = register_program_def_id(ns, def);
      clear_runtime_value(ensure_def_id(ns, def));
      remove_compiled_def(ns, def);
    }
    for def in &info.removed_defs {
      if let Some(def_id) = lookup_def_id(ns, def) {
        clear_runtime_value(def_id);
      }
      remove_compiled_def(ns, def);
    }
    for def in info.changed_defs.keys() {
      clear_runtime_value(register_program_def_id(ns, def));
      remove_compiled_def(ns, def);
    }
    program_code.insert(ns.to_owned(), file);
  }

  // `defimpl Type Trait` attaches to its type's definition, which may live in
  // a namespace this change did not touch. Commit validated attachments and
  // rebuild every type whose attached code changed, with its dependents.
  let before = impl_attach::generated_attachments();
  let after = impl_attach::commit_staged_impls(&mut program_code, staged_attachments);
  let mut seed_ids: HashSet<DefId> = HashSet::new();
  for key in before.keys().chain(after.iter()) {
    let (ns, def) = key;
    let Some(entry) = program_code.get(ns).and_then(|file| file.defs.get(def)) else {
      continue;
    };
    if before.get(key) != Some(&entry.code) {
      seed_ids.insert(register_program_def_id(ns, def));
    }
  }
  drop(program_code);
  {
    let mut source_cirru = PROGRAM_SOURCE_CIRRU.write().unwrap_or_else(|error| error.into_inner());
    for (ns, file) in &changes.added {
      if ns.ends_with(".$meta") {
        continue;
      }
      let defs = file
        .defs
        .iter()
        .map(|(def, entry)| (Arc::from(def.as_str()), entry.code.clone()))
        .collect();
      source_cirru.insert(ns.to_owned(), defs);
    }
    for ns in &changes.removed {
      source_cirru.remove(ns);
    }
    for (ns, info) in &changes.changed {
      if let Some(defs) = source_cirru.get_mut(ns) {
        for (def, change) in &info.added_defs {
          let code = match change {
            snapshot::DefinitionChange::Entry(entry) => entry.code.clone(),
            snapshot::DefinitionChange::Code(code) => code.clone(),
          };
          defs.insert(Arc::from(def.as_str()), code);
        }
        for def in &info.removed_defs {
          defs.remove(def.as_str());
        }
        for (def, change) in &info.changed_defs {
          let code = match change {
            snapshot::DefinitionChange::Entry(entry) => entry.code.clone(),
            snapshot::DefinitionChange::Code(code) => code.clone(),
          };
          defs.insert(Arc::from(def.as_str()), code);
        }
      }
    }
  }
  if !seed_ids.is_empty() {
    let affected = {
      let compiled = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data");
      let mut affected = collect_transitive_dependent_def_ids(&compiled, &seed_ids);
      affected.extend(seed_ids.iter().copied());
      affected
    };
    for def_id in &affected {
      clear_runtime_value(*def_id);
    }
    let mut compiled = PROGRAM_COMPILED_DATA_STATE.write().expect("open compiled program data");
    for file in compiled.values_mut() {
      file.defs.retain(|_, compiled_def| !affected.contains(&compiled_def.def_id));
    }
    compiled.retain(|_, file| !file.defs.is_empty());
  }

  Ok(())
}

/// clear runtime and compiled caches after reloading
pub fn clear_runtime_caches_for_reload(init_ns: Arc<str>, reload_ns: Arc<str>, reload_libs: bool) -> Result<(), String> {
  invalidate_field_write_shapes();
  crate::runner::macro_cache::clear_entries();
  if reload_libs {
    let mut runtime = PROGRAM_RUNTIME_DATA_STATE.write().expect("open runtime data");
    let mut compiled = PROGRAM_COMPILED_DATA_STATE.write().expect("open compiled program data");
    runtime.clear();
    compiled.clear();
    return Ok(());
  }

  let init_pkg = extract_pkg_from_ns(init_ns.to_owned()).ok_or_else(|| format!("failed to extract pkg from: {init_ns}"))?;
  let reload_pkg = extract_pkg_from_ns(reload_ns.to_owned()).ok_or_else(|| format!("failed to extract pkg from: {reload_ns}"))?;
  let ns_keys: Vec<Arc<str>> = {
    let index = PROGRAM_DEF_ID_INDEX.read().expect("read program def id index");
    index.by_ns.keys().cloned().collect()
  };

  let mut changes = snapshot::ChangesDict::default();
  for ns in ns_keys {
    if ns == init_pkg || ns == reload_pkg || ns.starts_with(&format!("{init_pkg}.")) || ns.starts_with(&format!("{reload_pkg}.")) {
      changes.changed.insert(
        ns,
        snapshot::FileChangeInfo {
          ns: Some(Cirru::Leaf(Arc::from("ns"))),
          added_defs: HashMap::new(),
          removed_defs: HashSet::new(),
          changed_defs: HashMap::new(),
        },
      );
    }
  }

  clear_runtime_caches_for_changes(&changes, false)
}

pub fn clear_runtime_caches_for_changes(changes: &snapshot::ChangesDict, reload_libs: bool) -> Result<(), String> {
  invalidate_field_write_shapes();
  crate::runner::macro_cache::clear_entries();
  if reload_libs {
    let mut runtime = PROGRAM_RUNTIME_DATA_STATE.write().expect("open runtime data");
    let mut compiled = PROGRAM_COMPILED_DATA_STATE.write().expect("open compiled program data");
    runtime.clear();
    compiled.clear();
    return Ok(());
  }

  let affected_def_ids = {
    let compiled = PROGRAM_COMPILED_DATA_STATE.read().expect("read compiled program data");
    let index = PROGRAM_DEF_ID_INDEX.read().expect("read program def id index");
    collect_reload_affected_def_ids(changes, &compiled, &index)
  };

  if affected_def_ids.is_empty() {
    return Ok(());
  }

  let mut runtime = PROGRAM_RUNTIME_DATA_STATE.write().expect("open runtime data");
  for def_id in &affected_def_ids {
    if let Some(slot) = runtime.get_mut(def_id.0 as usize) {
      *slot = RuntimeCell::Cold;
    }
  }

  let mut compiled = PROGRAM_COMPILED_DATA_STATE.write().expect("open compiled program data");
  for file in compiled.values_mut() {
    file.defs.retain(|_, compiled_def| !affected_def_ids.contains(&compiled_def.def_id));
  }
  compiled.retain(|_, file| !file.defs.is_empty());

  Ok(())
}

/// Return the original written code when `extract_program_data` synthesized a
/// top-level `calcit.core/impl-traits` wrapper for `(:impls …)`.
pub fn written_source_code_for_attached_def(ns: &str, def: &str, code: &Calcit) -> Option<Calcit> {
  impl_attach::written_source_code(ns, def, code)
}
