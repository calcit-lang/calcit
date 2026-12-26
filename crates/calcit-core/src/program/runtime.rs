use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Arc;

use crate::calcit::data_shape::{invalidate_field_write_shapes, program_registry_generation};
use crate::calcit::{Calcit, CalcitScope, CalcitThunk, CalcitThunkInfo};
use crate::call_stack::CallStackList;
use crate::runner;

use super::*;

#[derive(Default)]
struct LocalReadyDefCache {
  generation: usize,
  slots: Vec<Option<Calcit>>,
}

thread_local! {
  static LOCAL_READY_DEF_CACHE: RefCell<LocalReadyDefCache> = RefCell::new(LocalReadyDefCache::default());
}

pub(super) fn ensure_runtime_capacity(runtime: &mut ProgramRuntimeData, def_id: DefId) {
  let idx = def_id.0 as usize;
  if runtime.len() <= idx {
    runtime.resize(idx + 1, RuntimeCell::Cold);
  }
}

pub(super) fn register_program_def_id(ns: &str, def: &str) -> DefId {
  if let Some(def_id) = lookup_def_id(ns, def) {
    return def_id;
  }
  let mut index = PROGRAM_DEF_ID_INDEX.write().expect("write program def id index");
  if let Some(def_id) = index.by_ns.get(ns).and_then(|defs| defs.get(def)) {
    *def_id
  } else {
    let def_id = DefId(index.next_id);
    index.next_id += 1;
    index.by_ns.entry(Arc::from(ns)).or_default().insert(Arc::from(def), def_id);
    def_id
  }
}

pub fn ensure_def_id(ns: &str, def: &str) -> DefId {
  register_program_def_id(ns, def)
}

pub fn lookup_def_id(ns: &str, def: &str) -> Option<DefId> {
  let index = PROGRAM_DEF_ID_INDEX.read().expect("read program def id index");
  index.by_ns.get(ns).and_then(|defs| defs.get(def)).copied()
}

pub(super) fn collect_ns_def_ids(ns: &str) -> Vec<DefId> {
  let index = PROGRAM_DEF_ID_INDEX.read().expect("read program def id index");
  index.by_ns.get(ns).map(|defs| defs.values().copied().collect()).unwrap_or_default()
}

pub(super) fn write_runtime_cell(def_id: DefId, cell: RuntimeCell) {
  let mut runtime = PROGRAM_RUNTIME_DATA_STATE.write().expect("write runtime data");
  ensure_runtime_capacity(&mut runtime, def_id);
  runtime[def_id.0 as usize] = cell;
  invalidate_field_write_shapes();
}

pub(super) fn write_runtime_value(def_id: DefId, value: Calcit) {
  write_runtime_cell(def_id, RuntimeCell::Ready(value));
}

pub(super) fn write_runtime_lazy(def_id: DefId, code: Arc<Calcit>, info: Arc<CalcitThunkInfo>) {
  write_runtime_cell(def_id, RuntimeCell::Lazy { code, info });
}

pub(super) fn clear_runtime_value(def_id: DefId) {
  invalidate_field_write_shapes();
  crate::runner::macro_cache::clear_entries();
  let mut runtime = PROGRAM_RUNTIME_DATA_STATE.write().expect("write runtime data");
  if let Some(slot) = runtime.get_mut(def_id.0 as usize) {
    *slot = RuntimeCell::Cold;
  }
}

pub fn mark_runtime_def_cold(ns: &str, def: &str) {
  let def_id = ensure_def_id(ns, def);
  clear_runtime_value(def_id);
}

pub fn seed_runtime_lazy_from_compiled(ns: &str, def: &str) -> bool {
  let Some((def_id, preprocessed_code)) = with_compiled_def(ns, def, |compiled| {
    if compiled.kind == CompiledDefKind::LazyValue {
      Some((compiled.def_id, compiled.preprocessed_code.clone()))
    } else {
      None
    }
  })
  .flatten() else {
    return false;
  };

  match lookup_runtime_cell_by_id(def_id) {
    Some(RuntimeCell::Lazy { .. } | RuntimeCell::Ready(_) | RuntimeCell::Resolving | RuntimeCell::Errored(_)) => false,
    Some(RuntimeCell::Cold) | None => {
      write_runtime_lazy(
        def_id,
        Arc::new(preprocessed_code),
        Arc::new(CalcitThunkInfo {
          ns: Arc::from(ns),
          def: Arc::from(def),
        }),
      );
      true
    }
  }
}

pub(super) fn clear_runtime_ns(ns: &str) {
  let def_ids = collect_ns_def_ids(ns);
  if def_ids.is_empty() {
    return;
  }
  invalidate_field_write_shapes();
  crate::runner::macro_cache::clear_entries();
  let mut runtime = PROGRAM_RUNTIME_DATA_STATE.write().expect("write runtime data");
  for def_id in def_ids {
    if let Some(slot) = runtime.get_mut(def_id.0 as usize) {
      *slot = RuntimeCell::Cold;
    }
  }
}

pub fn lookup_runtime_cell_by_id(def_id: DefId) -> Option<RuntimeCell> {
  let runtime = PROGRAM_RUNTIME_DATA_STATE.read().expect("read runtime data");
  runtime.get(def_id.0 as usize).cloned()
}

pub fn lookup_runtime_cell(ns: &str, def: &str) -> Option<RuntimeCell> {
  lookup_def_id(ns, def).and_then(lookup_runtime_cell_by_id)
}

pub fn lookup_runtime_ready_by_id(def_id: DefId) -> Option<Calcit> {
  match lookup_runtime_cell_by_id(def_id)? {
    RuntimeCell::Ready(value) => Some(value),
    _ => None,
  }
}

pub fn lookup_runtime_ready(ns: &str, def: &str) -> Option<Calcit> {
  lookup_def_id(ns, def).and_then(lookup_runtime_ready_by_id)
}

/// Find the source definition that owns a runtime metadata value.
///
/// A legacy unqualified impl tag names its source owner even before `Ready`.
/// Trait-backed impls carry the trait's tag, not their own definition identity;
/// those and other metadata use deterministic source-backed runtime equality.
pub(crate) fn find_source_def_for_runtime_value(ns: &str, target: &Calcit) -> Option<Arc<str>> {
  let source_defs = {
    let source = PROGRAM_CODE_DATA.read().expect("read program code");
    source.get(ns)?.defs.keys().cloned().collect::<HashSet<_>>()
  };
  if let Calcit::Impl(impl_value) = target
    && impl_value.origin().is_none()
  {
    let tagged_owner: Arc<str> = Arc::from(impl_value.name().ref_str());
    if source_defs.contains(tagged_owner.as_ref()) {
      return Some(tagged_owner);
    }
  }
  let candidates = {
    let index = PROGRAM_DEF_ID_INDEX.read().expect("read program def id index");
    index
      .by_ns
      .get(ns)?
      .iter()
      .filter(|(def, _)| source_defs.contains(def.as_ref()))
      .map(|(def, def_id)| (def.clone(), *def_id))
      .collect::<Vec<_>>()
  };
  let runtime = PROGRAM_RUNTIME_DATA_STATE.read().expect("read runtime data");
  let mut matches = candidates
    .into_iter()
    .filter_map(|(def, def_id)| match runtime.get(def_id.0 as usize) {
      Some(RuntimeCell::Ready(value)) if value == target => Some(def),
      _ => None,
    })
    .collect::<Vec<_>>();
  matches.sort();
  matches.into_iter().next()
}

pub fn mark_runtime_def_resolving(ns: &str, def: &str) {
  let def_id = ensure_def_id(ns, def);
  write_runtime_cell(def_id, RuntimeCell::Resolving);
}

pub fn mark_runtime_def_errored(ns: &str, def: &str, message: Arc<str>) {
  let def_id = ensure_def_id(ns, def);
  write_runtime_cell(def_id, RuntimeCell::Errored(message));
}

pub(super) fn is_compiled_executable_kind(kind: &CompiledDefKind) -> bool {
  matches!(
    kind,
    CompiledDefKind::Fn | CompiledDefKind::Macro | CompiledDefKind::Proc | CompiledDefKind::Syntax
  )
}

#[cfg(test)]
pub(super) fn lookup_compiled_executable_code(ns: &str, def: &str) -> Option<Calcit> {
  with_compiled_def(ns, def, |compiled| {
    if is_compiled_executable_kind(&compiled.kind) {
      Some(compiled.preprocessed_code.to_owned())
    } else {
      None
    }
  })
  .flatten()
}

pub(super) fn materialize_compiled_executable_payload(
  ns: &str,
  def: &str,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, RuntimeResolveError> {
  let Some(result) = with_compiled_def(ns, def, |compiled| {
    if !is_compiled_executable_kind(&compiled.kind) {
      return None;
    }

    match compiled.kind {
      CompiledDefKind::Proc | CompiledDefKind::Syntax => Some(Ok(compiled.preprocessed_code.to_owned())),
      CompiledDefKind::Fn | CompiledDefKind::Macro => Some(runner::evaluate_expr(
        &compiled.preprocessed_code,
        &CalcitScope::default(),
        ns,
        call_stack,
      )),
      CompiledDefKind::LazyValue | CompiledDefKind::Value => None,
    }
  })
  .flatten() else {
    return Ok(None);
  };

  let value = result.map_err(RuntimeResolveError::Eval)?;
  write_runtime_ready(ns, def, value.to_owned()).map_err(RuntimeResolveError::RuntimeSeed)?;
  Ok(Some(value))
}

pub fn resolve_compiled_executable_def(ns: &str, def: &str, call_stack: &CallStackList) -> Result<Option<Calcit>, RuntimeResolveError> {
  materialize_compiled_executable_payload(ns, def, call_stack)
}

pub(super) fn resolve_runtime_ready_value(value: Calcit, call_stack: &CallStackList) -> Result<Calcit, RuntimeResolveError> {
  match value {
    Calcit::Thunk(thunk) => thunk.evaluated_default(call_stack).map_err(RuntimeResolveError::Eval),
    _ => Ok(value),
  }
}

pub(super) fn resolve_runtime_cell_value(
  cell: RuntimeCell,
  mode: RuntimeResolveMode,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, RuntimeResolveError> {
  match cell {
    RuntimeCell::Lazy { code, info } => CalcitThunk::Code { code, info }
      .evaluated_default(call_stack)
      .map(Some)
      .map_err(RuntimeResolveError::Eval),
    RuntimeCell::Ready(value) => resolve_runtime_ready_value(value, call_stack).map(Some),
    RuntimeCell::Resolving | RuntimeCell::Errored(_) => {
      if matches!(mode, RuntimeResolveMode::Strict) {
        Err(RuntimeResolveError::RuntimeCell(cell))
      } else {
        Ok(None)
      }
    }
    RuntimeCell::Cold => Ok(None),
  }
}

pub(super) fn resolve_runtime_def_value(
  ns: &str,
  def: &str,
  def_id: Option<DefId>,
  mode: RuntimeResolveMode,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, RuntimeResolveError> {
  let runtime_def_id = def_id.or_else(|| lookup_def_id(ns, def));

  if let Some(def_id) = runtime_def_id {
    match lookup_runtime_cell_by_id(def_id) {
      Some(RuntimeCell::Cold) | None => {
        let _ = seed_runtime_lazy_from_compiled(ns, def);
        // Re-read only after seeding changed the cell
        if let Some(cell) = lookup_runtime_cell_by_id(def_id) {
          return resolve_runtime_cell_value(cell, mode, call_stack);
        }
      }
      Some(cell) => {
        // Fast path: reuse the already-read cell (avoids redundant RwLock read)
        return resolve_runtime_cell_value(cell, mode, call_stack);
      }
    }
  }

  Ok(None)
}

pub fn resolve_runtime_or_compiled_def(
  ns: &str,
  def: &str,
  def_id: Option<DefId>,
  mode: RuntimeResolveMode,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, RuntimeResolveError> {
  if let Some(id) = def_id {
    let generation = program_registry_generation();
    let idx = id.0 as usize;
    let fast_hit = LOCAL_READY_DEF_CACHE.with(|cell| {
      let cache = cell.borrow();
      if cache.generation == generation {
        cache.slots.get(idx).and_then(Clone::clone)
      } else {
        None
      }
    });
    if let Some(ready) = fast_hit {
      return Ok(Some(ready));
    }
  }

  let resolved = if let Some(value) = resolve_runtime_def_value(ns, def, def_id, mode, call_stack)? {
    Some(value)
  } else {
    materialize_compiled_executable_payload(ns, def, call_stack)?
  };

  if let (Some(id), Some(val)) = (def_id, &resolved)
    && !matches!(val, Calcit::Thunk(_))
  {
    let post_gen = program_registry_generation();
    let idx = id.0 as usize;
    if idx < 65_536 {
      LOCAL_READY_DEF_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if cache.generation != post_gen {
          cache.generation = post_gen;
          cache.slots.clear();
        }
        if cache.slots.len() <= idx {
          cache.slots.resize(idx + 1, None);
        }
        cache.slots[idx] = Some(val.clone());
      });
    }
  }

  Ok(resolved)
}

pub(super) fn register_program_def_ids(program_data: &ProgramCodeData) {
  let mut index = PROGRAM_DEF_ID_INDEX.write().expect("write program def id index");
  let ProgramDefIdIndex { next_id, by_ns } = &mut *index;
  for (ns, file) in program_data {
    let ns_defs = by_ns.entry(Arc::clone(ns)).or_default();
    for def in file.defs.keys() {
      ns_defs.entry(Arc::clone(def)).or_insert_with(|| {
        let def_id = DefId(*next_id);
        *next_id += 1;
        def_id
      });
    }
  }
}

/// Store a resolved value with its source declaration identity when missing.
/// Unevaluated thunks remain lazy; aliases preserve an existing identity.
pub fn write_runtime_ready(ns: &str, def: &str, value: Calcit) -> Result<(), String> {
  let def_id = ensure_def_id(ns, def);

  match value {
    Calcit::Thunk(CalcitThunk::Code { code, info }) => write_runtime_lazy(def_id, code, info),
    other => write_runtime_value(def_id, with_runtime_definition_ref(ns, def, other)),
  }

  Ok(())
}

/// Qualify metadata once, before either storing it or returning it to a caller.
/// Aliases and trait decoration must retain an existing declaration identity.
pub(crate) fn with_runtime_definition_ref(ns: &str, def: &str, value: Calcit) -> Calcit {
  match value {
    Calcit::Trait(trait_def) if trait_def.definition_ref.is_none() => {
      Calcit::Trait(Arc::new(trait_def.as_ref().clone().with_definition_ref(ns, def)))
    }
    Calcit::StructDef(struct_def) if struct_def.definition_ref.is_none() => {
      Calcit::StructDef(Arc::new(struct_def.as_ref().clone().with_definition_ref(ns, def)))
    }
    Calcit::EnumDef(enum_def) if enum_def.definition_ref().is_none() => {
      Calcit::EnumDef(Arc::new(enum_def.as_ref().clone().with_definition_ref(ns, def)))
    }
    other => other,
  }
}
