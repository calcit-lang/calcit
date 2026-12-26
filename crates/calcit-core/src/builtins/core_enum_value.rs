//! Runtime results use the same nominal definitions as core source constructors.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use crate::calcit::data_shape::program_registry_generation;
use crate::calcit::{CORE_NS, Calcit, CalcitEnumDef, CalcitEnumValue, CalcitErr, CalcitErrKind, empty_enum_extra};
use crate::call_stack::CallStackList;

type CachedDefinitions = HashMap<&'static str, (usize, Arc<CalcitEnumDef>)>;
static CORE_ENUM_CACHE: LazyLock<Mutex<CachedDefinitions>> = LazyLock::new(|| Mutex::new(HashMap::new()));

static TAG_SOME: LazyLock<Arc<Calcit>> = LazyLock::new(|| Arc::new(Calcit::tag("some")));
static TAG_NONE: LazyLock<Arc<Calcit>> = LazyLock::new(|| Arc::new(Calcit::tag("none")));
static TAG_OK: LazyLock<Arc<Calcit>> = LazyLock::new(|| Arc::new(Calcit::tag("ok")));
static TAG_ERR: LazyLock<Arc<Calcit>> = LazyLock::new(|| Arc::new(Calcit::tag("err")));

#[derive(Default)]
struct LocalCoreEnumCache {
  generation: usize,
  option_def: Option<Arc<CalcitEnumDef>>,
  result_def: Option<Arc<CalcitEnumDef>>,
}

thread_local! {
  static LOCAL_CORE_ENUM_CACHE: RefCell<LocalCoreEnumCache> = RefCell::new(LocalCoreEnumCache::default());
}

#[inline]
fn cached_tag_arc(tag: &str) -> Arc<Calcit> {
  match tag {
    "some" => Arc::clone(&TAG_SOME),
    "none" => Arc::clone(&TAG_NONE),
    "ok" => Arc::clone(&TAG_OK),
    "err" => Arc::clone(&TAG_ERR),
    _ => Arc::new(Calcit::tag(tag)),
  }
}

pub fn core_enum_def(name: &'static str) -> Result<Arc<CalcitEnumDef>, CalcitErr> {
  let generation = program_registry_generation();
  if matches!(name, "Option" | "Result") {
    let hit = LOCAL_CORE_ENUM_CACHE.with(|cell| {
      let cache = cell.borrow();
      if cache.generation != generation {
        return None;
      }
      match name {
        "Option" => cache.option_def.clone(),
        "Result" => cache.result_def.clone(),
        _ => None,
      }
    });
    if let Some(def) = hit {
      return Ok(def);
    }
  }

  // Resolving can preprocess a definition and change the generation. Never hold
  // the cache lock across that work; a changed generation forces a fresh lookup.
  if let Some((cached, def)) = CORE_ENUM_CACHE.lock().unwrap_or_else(|e| e.into_inner()).get(name)
    && *cached == generation
  {
    let cloned = def.clone();
    store_local_core_enum_def(name, generation, &cloned);
    return Ok(cloned);
  }
  let def = match crate::runner::eval_symbol_from_program(name, CORE_NS, &CallStackList::default())? {
    Some(Calcit::EnumDef(def)) => def,
    Some(other) => {
      return Err(CalcitErr::use_str(
        CalcitErrKind::Type,
        format!("calcit.core/{name} is expected to be an enum definition, but resolved to: {other}"),
      ));
    }
    None => {
      return Err(CalcitErr::use_str(
        CalcitErrKind::Var,
        format!("calcit.core/{name} is unavailable, cannot build a nominal result"),
      ));
    }
  };
  let post_gen = program_registry_generation();
  CORE_ENUM_CACHE
    .lock()
    .unwrap_or_else(|e| e.into_inner())
    .insert(name, (post_gen, def.clone()));
  store_local_core_enum_def(name, post_gen, &def);
  Ok(def)
}

#[inline]
fn store_local_core_enum_def(name: &'static str, generation: usize, def: &Arc<CalcitEnumDef>) {
  if !matches!(name, "Option" | "Result") {
    return;
  }
  LOCAL_CORE_ENUM_CACHE.with(|cell| {
    let mut cache = cell.borrow_mut();
    if cache.generation != generation {
      cache.generation = generation;
      cache.option_def = None;
      cache.result_def = None;
    }
    match name {
      "Option" => cache.option_def = Some(Arc::clone(def)),
      "Result" => cache.result_def = Some(Arc::clone(def)),
      _ => {}
    }
  });
}

#[inline]
pub fn value0(name: &'static str, tag: &str) -> Result<Calcit, CalcitErr> {
  Ok(Calcit::Enum(CalcitEnumValue {
    tag: cached_tag_arc(tag),
    extra: empty_enum_extra(),
    sum_type: Some(core_enum_def(name)?),
  }))
}

#[inline]
pub fn value1(name: &'static str, tag: &str, payload: Calcit) -> Result<Calcit, CalcitErr> {
  Ok(Calcit::Enum(CalcitEnumValue {
    tag: cached_tag_arc(tag),
    extra: Arc::from([payload]),
    sum_type: Some(core_enum_def(name)?),
  }))
}

pub fn value(name: &'static str, tag: &str, extra: Vec<Calcit>) -> Result<Calcit, CalcitErr> {
  match extra.len() {
    0 => value0(name, tag),
    1 => {
      let mut it = extra.into_iter();
      value1(name, tag, it.next().expect("checked 1 element"))
    }
    _ => Ok(Calcit::Enum(CalcitEnumValue::new(
      cached_tag_arc(tag),
      extra,
      Some(core_enum_def(name)?),
    ))),
  }
}
