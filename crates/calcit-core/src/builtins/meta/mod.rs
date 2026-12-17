use crate::{
  calcit::{Calcit, CalcitErr, CalcitErrKind, CalcitTypeAnnotation, gen_core_id, register_type_slot},
  call_stack::{self, CallStackList},
  data::edn,
  program, runner, snapshot,
  util::number::f64_to_usize,
  util::string::extract_ns_def,
};

use std::cmp::Ordering;
use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, LazyLock, Mutex, atomic};

mod buffers_and_predicates;
mod cirru_format;
mod enums;
mod methods;
#[cfg(test)]
mod tests;
mod traits;

pub use buffers_and_predicates::{
  bool_question, buffer, buffer_count, buffer_from_utf8, buffer_to_utf8, enum_question, fn_question, is_spreading_mark, list_question,
  map_question, nil_question, number_question, set_question, string_question, struct_question, symbol_question, tag_question,
};
pub use cirru_format::{
  cirru_nth, cirru_quote_leaf_text, cirru_quote_to_list, cirru_type, data_to_code, extract_code_into_edn, format_cirru,
  format_cirru_edn, format_cirru_one_liner, format_to_cirru, format_to_lisp, parse_cirru, parse_cirru_list, try_parse_cirru,
  try_parse_cirru_edn, try_parse_cirru_list, try_parse_edn_value, turn_symbol, turn_tag,
};
pub use enums::{
  assoc, enum_count, enum_def_has_variant, enum_def_variant_arity, enum_definition, enum_impls, enum_nth, enum_params, enum_validate,
  new_enum_value, new_named_enum_value,
};
pub use methods::{assert_traits, invoke_method, trait_call};
pub(crate) use methods::{build_dyn_trait_vtable, invoke_method_with_warning};
#[allow(unused_imports)]
pub(crate) use traits::with_implicit_self_generic;
pub use traits::{enum_impl_traits, impl_get, impl_nth, impl_origin, struct_impl_traits, trait_new};
pub(crate) use traits::{
  parse_trait_method_signature, qualify_trait_member_type_form, validate_trait_self_assoc_projections,
  with_implicit_self_generic_in_method_hint,
};

static JS_SYMBOL_INDEX: AtomicUsize = AtomicUsize::new(0);

pub(crate) static NS_SYMBOL_DICT: LazyLock<Mutex<HashMap<Arc<str>, usize>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

// Tracks the current top-level def being preprocessed, keyed as "ns/def".
// This makes gensym counters per-definition rather than per-namespace,
// ensuring stable gensym numbers regardless of preprocessing order.
thread_local! {
  pub(crate) static CURRENT_COMPILING_DEF: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

pub(crate) fn current_compiling_key(file_ns: &str) -> Arc<str> {
  CURRENT_COMPILING_DEF.with(|cell| match cell.borrow().as_ref() {
    Some(definition) => Arc::from(definition.as_str()),
    None => Arc::from(file_ns),
  })
}

pub(crate) fn current_gensym_index(file_ns: &str) -> usize {
  let key = current_compiling_key(file_ns);
  NS_SYMBOL_DICT.lock().expect("read gensym counter").get(&key).copied().unwrap_or(1)
}

/// Rewind the counter when a form is preprocessed again from the same state.
pub(crate) fn set_gensym_index(file_ns: &str, index: usize) {
  let key = current_compiling_key(file_ns);
  NS_SYMBOL_DICT.lock().expect("set gensym counter").insert(key, index);
}

pub(crate) fn advance_gensym_index(file_ns: &str, delta: usize) {
  if delta == 0 {
    return;
  }
  let key = current_compiling_key(file_ns);
  let mut counters = NS_SYMBOL_DICT.lock().expect("advance gensym counter");
  let next = counters.get(&key).copied().unwrap_or(1).saturating_add(delta);
  counters.insert(key, next);
}

/// Runs `f` with the current-compiling-def context set to `ns/def`.
/// Restores the previous context on return (supports reentrant calls).
/// Also resets the gensym counter for this def so gensym sequences are always stable.
/// Resolve short type names against the namespace of the declaration that wrote them.
pub(super) fn qualify_in_definition_namespace(
  annotation: Arc<CalcitTypeAnnotation>,
  definition_ref: Option<&Arc<str>>,
) -> Arc<CalcitTypeAnnotation> {
  match definition_ref.and_then(|reference| reference.rsplit_once('/')) {
    Some((ns, _)) => crate::calcit::type_refs::qualify_namespace_type_refs(annotation, ns),
    None => annotation,
  }
}

pub fn with_compiling_def<R, E>(ns: &str, def: &str, f: impl FnOnce() -> Result<R, E>) -> Result<R, E> {
  let prev = CURRENT_COMPILING_DEF.with(|cell| cell.borrow_mut().take());
  let key = format!("{ns}/{def}");
  CURRENT_COMPILING_DEF.with(|cell| *cell.borrow_mut() = Some(key.clone()));
  // Reset counter so gensym numbers within this def always start at 1.
  NS_SYMBOL_DICT.lock().expect("reset gensym counter").remove(key.as_str());
  let result = f();
  CURRENT_COMPILING_DEF.with(|cell| *cell.borrow_mut() = prev);
  result
}

pub fn type_of(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  use Calcit::*;

  match &xs[0] {
    Nil => Ok(Calcit::tag("nil")),
    Unit => Ok(Calcit::tag("unit")),
    Bool(..) => Ok(Calcit::tag("bool")),
    Number(..) => Ok(Calcit::tag("number")),
    Symbol { .. } => Ok(Calcit::tag("symbol")),
    Tag(..) => Ok(Calcit::tag("tag")),
    Str(..) => Ok(Calcit::tag("string")),
    Thunk(..) => Ok(Calcit::tag("thunk")), // internal
    Ref(..) => Ok(Calcit::tag("ref")),
    Enum { .. } => Ok(Calcit::tag("enum")),
    Buffer(..) => Ok(Calcit::tag("buffer")),
    BufList(..) => Ok(Calcit::tag("buf-list")),
    CirruQuote(..) => Ok(Calcit::tag("cirru-quote")),
    Recur(..) => Ok(Calcit::tag("recur")),
    List(..) => Ok(Calcit::tag("list")),
    Set(..) => Ok(Calcit::tag("set")),
    Map(..) => Ok(Calcit::tag("map")),
    Struct { .. } => Ok(Calcit::tag("struct")),
    StructDef { .. } => Ok(Calcit::tag("struct-def")),
    EnumDef { .. } => Ok(Calcit::tag("enum-def")),
    UnionDef { .. } => Ok(Calcit::tag("union-def")),
    Proc(..) => Ok(Calcit::tag("fn")), // special kind proc, but also fn
    Macro { .. } => Ok(Calcit::tag("macro")),
    Fn { .. } => Ok(Calcit::tag("fn")),
    Syntax(..) => Ok(Calcit::tag("syntax")),
    Method(..) => Ok(Calcit::tag("method")),
    RawCode(..) => Ok(Calcit::tag("raw-code")),
    Local { .. } => Ok(Calcit::tag("local")),
    Import { .. } => Ok(Calcit::tag("import")),
    Registered(..) => Ok(Calcit::tag("registered")),
    Trait(..) => Ok(Calcit::tag("trait")),
    DynTrait(..) => Ok(Calcit::tag("dyn-trait")),
    Impl(..) => Ok(Calcit::tag("impl")),
    AnyBox(..) => Ok(Calcit::tag("any-box")),
    AnyRef(..) => Ok(Calcit::tag("any-ref")),
  }
}

pub fn recur(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  Ok(Calcit::Recur(xs.to_vec()))
}

pub fn reset_gensym_index(_xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  force_reset_gensym_index()?;
  Ok(Calcit::Unit)
}

pub fn force_reset_gensym_index() -> Result<(), String> {
  let mut ns_symbol_dict = NS_SYMBOL_DICT.lock().expect("write symbols");
  ns_symbol_dict.clear();
  Ok(())
}

pub fn reset_js_gensym_index() {
  let _ = JS_SYMBOL_INDEX.swap(0, atomic::Ordering::SeqCst);
}

// for emitting js
pub fn js_gensym(name: &str) -> String {
  let idx = JS_SYMBOL_INDEX.fetch_add(1, atomic::Ordering::SeqCst);
  let n = idx + 1; // use 1 as first value since previous implementation did this

  let mut chunk = String::from(name);
  chunk.push_str("_AUTO_");
  chunk.push_str(&n.to_string());
  chunk
}

const DEFAULT_ID_CHARSET: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
const MAX_GENERATE_ID_SIZE: usize = 65_536;
static CUSTOM_ID_COUNTER: atomic::AtomicU64 = atomic::AtomicU64::new(1);

fn generate_id_with_charset(size: usize, charset: &str) -> Result<Arc<str>, CalcitErr> {
  if size > MAX_GENERATE_ID_SIZE {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("generate-id! size {size} exceeds maximum supported length {MAX_GENERATE_ID_SIZE}"),
    ));
  }
  let chars: Vec<char> = charset.chars().collect();
  if chars.is_empty() {
    return Err(CalcitErr::use_str(CalcitErrKind::Type, "generate-id! charset cannot be empty"));
  }
  let mut out = String::with_capacity(size);
  let mut state = CUSTOM_ID_COUNTER
    .fetch_add(1, atomic::Ordering::Relaxed)
    .wrapping_mul(0x9e37_79b9_7f4a_7c15);
  for _ in 0..size {
    state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^= z >> 31;
    let idx = (z as usize) % chars.len();
    out.push(chars[idx]);
  }
  Ok(out.into())
}

/// Generate a unique identifier string; optional `(size)` and `(size charset)` arguments
/// align with the JS Typed-IR runtime contract (#3180).
pub fn generate_id(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() > 2 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "generate-id! expected 0 to 2 arguments (size, charset), but received:",
      xs,
    );
  }
  let size = match xs.first() {
    Some(Calcit::Number(n)) => match f64_to_usize(*n) {
      Ok(size) => Some(size),
      Err(e) => return CalcitErr::err_str(CalcitErrKind::Type, e),
    },
    Some(a) => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("generate-id! expected a number for size, but received: {a}"),
      );
    }
    None => None,
  };

  match (size, xs.get(1)) {
    (None, None) => Ok(Calcit::Str(gen_core_id())),
    (Some(n), None) => Ok(Calcit::Str(generate_id_with_charset(n, DEFAULT_ID_CHARSET)?)),
    (Some(n), Some(Calcit::Str(s))) => Ok(Calcit::Str(generate_id_with_charset(n, s)?)),
    (Some(_), Some(other)) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("generate-id! expected a string for charset, but received: {other}"),
    ),
    (a, b) => CalcitErr::err_str(
      CalcitErrKind::Arity,
      format!("generate-id! expected a number for size or a string for charset, but received: {a:?} {b:?}"),
    ),
  }
}

pub fn display_stack(_xs: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  call_stack::show_stack(call_stack);
  Ok(Calcit::Unit)
}

pub fn native_compare(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return crate::builtins::err_arity("&compare requires 2 arguments, but received:", xs);
  }
  match xs[0].cmp(&xs[1]) {
    Ordering::Less => Ok(Calcit::Number(-1.0)),
    Ordering::Greater => Ok(Calcit::Number(1.0)),
    Ordering::Equal => Ok(Calcit::Number(0.0)),
  }
}

#[allow(dead_code)]
pub fn register_calcit_builtin_impls(_xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  // JS runtime uses this to register builtin impls. Native runtime treats it as a no-op.
  Ok(Calcit::Unit)
}

pub fn no_op() -> Result<Calcit, CalcitErr> {
  Ok(Calcit::Unit)
}

pub fn get_os(_xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  // https://doc.rust-lang.org/std/env/consts/constant.OS.html
  Ok(Calcit::tag(std::env::consts::OS))
}

fn parse_ns_def_arg(value: &Calcit) -> Result<(String, String), CalcitErr> {
  let text = match value {
    Calcit::Str(s) => s.as_ref().trim_start_matches('|').to_string(),
    Calcit::Symbol { sym, .. } => sym.to_string(),
    other => {
      let msg = format!(
        "expected ns/def string or symbol, but received: {}",
        type_of(std::slice::from_ref(other))?.lisp_str()
      );
      return Err(CalcitErr::use_str(CalcitErrKind::Type, msg));
    }
  };
  extract_ns_def(&text).map_err(|e| CalcitErr::use_str(CalcitErrKind::Syntax, e))
}

/// Lookup `:doc` metadata for a definition in `ns/def` form.
pub fn get_def_doc(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&get-def-doc expected 1 argument, but received:", xs);
  }
  let (ns, def) = parse_ns_def_arg(&xs[0])?;
  let doc = program::lookup_def_doc(&ns, &def).unwrap_or_default();
  Ok(Calcit::Str(doc.into()))
}

/// Lookup `:schema` metadata for a definition in `ns/def` form, returned as EDN data.
pub fn get_def_schema(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&get-def-schema expected 1 argument, but received:", xs);
  }
  let (ns, def) = parse_ns_def_arg(&xs[0])?;
  if !program::has_def_code(&ns, &def) {
    return CalcitErr::err_str(CalcitErrKind::Var, format!("definition not found: {ns}/{def}"));
  }
  let schema = program::lookup_def_schema(&ns, &def);
  let edn = snapshot::schema_annotation_to_edn(schema.as_ref());
  Ok(edn::edn_to_calcit(&edn, &Calcit::Nil))
}

pub fn async_sleep(xs: Vec<Calcit>, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  use std::{thread, time};
  let sec = if xs.is_empty() {
    1.0
  } else if let Calcit::Number(n) = xs[0] {
    n
  } else {
    return Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Type,
      "async-sleep expected a number, but received an invalid type",
      call_stack,
    ));
  };

  runner::track::track_task_add();

  let _handle = thread::spawn(move || {
    let ten_secs = time::Duration::from_secs(sec.round() as u64);
    runner::track::wait_for_shutdown(ten_secs);

    runner::track::track_task_release();
  });

  // handle.join();

  Ok(Calcit::Unit)
}

pub fn hash(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&hash expected 1 argument, but received:", xs);
  }

  let mut s = DefaultHasher::new();
  xs[0].hash(&mut s);
  Ok(Calcit::Number(s.finish() as f64))
}

/// `deftype-slot` proc: declare a named type slot for late binding.
/// Usage: `(deftype-slot :dispatch-op)`
pub fn deftype_slot(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "deftype-slot expected 1 argument (tag name), but received:",
      xs,
    );
  }
  let name: Arc<str> = match &xs[0] {
    Calcit::Tag(t) => Arc::from(t.ref_str()),
    Calcit::Str(s) => Arc::from(s.as_ref()),
    a => {
      return CalcitErr::err_str(CalcitErrKind::Type, format!("deftype-slot expected a tag or string name, got: {a}"));
    }
  };
  register_type_slot(name).map_err(|e| CalcitErr::use_str(CalcitErrKind::Unexpected, e))?;
  Ok(Calcit::Unit)
}
