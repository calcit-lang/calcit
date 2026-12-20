use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Weak};

use super::DataShapeGraph;
use crate::calcit::{CORE_NS, CalcitStructDef, CalcitTypeAnnotation};

pub(super) const FIELD_WRITE_CACHE_ENTRIES: usize = 256;
pub(super) const FIELD_WRITE_CACHE_NODES: usize = 16_384;
pub(super) static FIELD_WRITE_GENERATION: AtomicUsize = AtomicUsize::new(0);

type FieldWriteKey = (usize, Option<Arc<str>>);
type FieldWriteEntry = (Weak<CalcitTypeAnnotation>, Arc<DataShapeGraph>);

#[derive(Default)]
pub(super) struct FieldWriteCache {
  pub(super) generation: usize,
  pub(super) entries: HashMap<FieldWriteKey, FieldWriteEntry>,
  pub(super) nodes: usize,
}

thread_local! {
  pub(super) static FIELD_WRITE_CACHE: RefCell<FieldWriteCache> = RefCell::new(FieldWriteCache::default());
}

/// Invalidate every thread's derived shapes when the program registry changes.
/// Runtime/compiler ownership already serializes registry changes; the atomic
/// generation also prevents a previously populated worker cache from surviving reload.
pub(crate) fn invalidate_field_write_shapes() {
  FIELD_WRITE_GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// Current registry generation; derived caches compare it to detect program changes.
pub(crate) fn program_registry_generation() -> usize {
  FIELD_WRITE_GENERATION.load(Ordering::Acquire)
}

/// Scoped type slots are thread-local and must not reuse another binding's graph.
pub(crate) fn clear_local_field_write_shapes() {
  FIELD_WRITE_CACHE.with(|cache| *cache.borrow_mut() = FieldWriteCache::default());
}

/// Cache successful shapes by the live annotation allocation and its source
/// scope. A name alone cannot distinguish applied or locally rebuilt schemas.
/// Failed builds are retried because unresolved definitions may become ready.
pub(crate) fn field_write_shape(definition: &CalcitStructDef, pos: usize) -> Option<Arc<DataShapeGraph>> {
  let target = definition.field_types.get(pos)?;
  if !needs_deep_field_check(target) {
    return None;
  }
  let generation = FIELD_WRITE_GENERATION.load(Ordering::Acquire);
  let key = (Arc::as_ptr(target) as usize, definition.definition_ref.clone());
  let cached = FIELD_WRITE_CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    if cache.generation != generation {
      *cache = FieldWriteCache {
        generation,
        ..Default::default()
      };
    }
    let hit = cache.entries.get(&key).and_then(|(annotation, shape)| {
      annotation
        .upgrade()
        .filter(|annotation| Arc::ptr_eq(annotation, target))
        .map(|_| shape.clone())
    });
    if hit.is_none()
      && let Some((_, stale)) = cache.entries.remove(&key)
    {
      cache.nodes = cache.nodes.saturating_sub(stale.nodes.len());
    }
    hit
  });
  if cached.is_some() {
    return cached;
  }
  let owner_ns = definition
    .definition_ref
    .as_deref()
    .and_then(|path| path.rsplit_once('/'))
    .map_or(CORE_NS, |(ns, _)| ns);
  // Resolution can evaluate definitions. Never retain a cache borrow across it.
  let shape = Arc::new(DataShapeGraph::for_field_write(target, owner_ns)?);
  FIELD_WRITE_CACHE.with(|cache| {
    let mut cache = cache.borrow_mut();
    if FIELD_WRITE_GENERATION.load(Ordering::Acquire) == generation && cache.generation == generation {
      if cache.entries.len() >= FIELD_WRITE_CACHE_ENTRIES || cache.nodes.saturating_add(shape.nodes.len()) > FIELD_WRITE_CACHE_NODES {
        let mut reclaimed_nodes = 0;
        cache.entries.retain(|_, (annotation, old_shape)| {
          if annotation.strong_count() > 0 {
            true
          } else {
            reclaimed_nodes += old_shape.nodes.len();
            false
          }
        });
        cache.nodes = cache.nodes.saturating_sub(reclaimed_nodes);
      }
      if cache.entries.len() < FIELD_WRITE_CACHE_ENTRIES && cache.nodes.saturating_add(shape.nodes.len()) <= FIELD_WRITE_CACHE_NODES {
        cache.nodes += shape.nodes.len();
        cache.entries.insert(key, (Arc::downgrade(target), shape.clone()));
      }
    }
  });
  Some(shape)
}

pub(super) fn needs_deep_field_check(target: &CalcitTypeAnnotation) -> bool {
  matches!(
    target,
    CalcitTypeAnnotation::List(_)
      | CalcitTypeAnnotation::Tuple(_)
      | CalcitTypeAnnotation::Map(_, _)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::Ref(_, _)
      | CalcitTypeAnnotation::TypeRef(..)
      | CalcitTypeAnnotation::Struct(..)
      | CalcitTypeAnnotation::Enum(..)
      | CalcitTypeAnnotation::TypeSlot(_)
  )
}
