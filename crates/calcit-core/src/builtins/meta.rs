use crate::builtins::option_value;
use crate::calcit::type_annotation::{collect_runtime_type_bindings, validate_runtime_generic_where_bounds};
use crate::{
  builtins,
  calcit::{
    self, Calcit, CalcitEnumDef, CalcitEnumValue, CalcitErr, CalcitErrKind, CalcitImpl, CalcitImport, CalcitList, CalcitLocal,
    CalcitProc, CalcitStructValue, CalcitSymbolInfo, CalcitSyntax, CalcitTrait, CalcitTypeAnnotation, GEN_NS, GENERATED_DEF,
    brief_type_of_value, format_proc_examples_hint, gen_core_id, register_type_slot, value_matches_type_annotation,
  },
  call_stack::{self, CallStackList},
  codegen::gen_ir::dump_code,
  data::{
    cirru::{self, cirru_to_calcit},
    data_to_calcit,
    edn::{self, edn_to_calcit},
  },
  program, runner, snapshot,
  util::number::f64_to_usize,
  util::string::extract_ns_def,
};

use cirru_edn::EdnTag;
use cirru_parser::Cirru;

use std::sync::atomic::AtomicUsize;
use std::sync::{Arc, atomic};
use std::{cmp::Ordering, collections::HashMap};
use std::{collections::hash_map::DefaultHasher, sync::Mutex};
use std::{
  hash::{Hash, Hasher},
  sync::LazyLock,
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
fn qualify_in_definition_namespace(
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

pub fn format_to_lisp(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match xs.first() {
    Some(v) => Ok(Calcit::Str(v.lisp_str().into())),
    None => crate::builtins::err_arity("format-to-lisp requires 1 argument, but received:", xs),
  }
}

pub fn format_to_cirru(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match xs.first() {
    Some(v) => cirru_parser::format(&[transform_code_to_cirru(v)], false.into())
      .map(|s| Calcit::Str(s.into()))
      .map_err(|e| CalcitErr::use_str(CalcitErrKind::Syntax, e)),
    None => crate::builtins::err_arity("format-to-cirru requires 1 argument, but received:", xs),
  }
}

fn transform_code_to_cirru(x: &Calcit) -> Cirru {
  match x {
    Calcit::List(ys) => {
      let mut xs: Vec<Cirru> = Vec::with_capacity(ys.len());
      ys.traverse(&mut |y| {
        xs.push(transform_code_to_cirru(y));
      });
      Cirru::List(xs)
    }
    Calcit::Symbol { sym, .. } => Cirru::Leaf((**sym).into()),
    Calcit::Local(CalcitLocal { sym, .. }) => Cirru::Leaf((**sym).into()),
    Calcit::Import(CalcitImport { def, .. }) => Cirru::Leaf((format!("{def}")).into()), // TODO ns
    Calcit::Registered(alias) => Cirru::Leaf((**alias).into()),
    Calcit::Syntax(s, _ns) => Cirru::Leaf(s.as_ref().into()),
    Calcit::Proc(s) => Cirru::Leaf(s.as_ref().into()),
    a => Cirru::leaf(format!("{a}")),
  }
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

pub fn parse_cirru_list(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match xs.first() {
    Some(Calcit::Str(s)) => match cirru_parser::parse(s) {
      Ok(nodes) => Ok(cirru::cirru_to_calcit(&Cirru::List(nodes))),
      Err(e) => CalcitErr::err_str(
        CalcitErrKind::Syntax,
        format!("parse-cirru-list failed:\n{}", e.format_detailed(Some(s))),
      ),
    },
    Some(a) => {
      let msg = format!(
        "parse-cirru-list requires a string, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::ParseCirruList).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    None => {
      let hint = format_proc_examples_hint(&CalcitProc::ParseCirruList).unwrap_or_default();
      CalcitErr::err_str_with_hint(
        CalcitErrKind::Arity,
        "parse-cirru-list requires 1 argument, but received none".to_string(),
        hint,
      )
    }
  }
}

/// it returns a piece of quoted Cirru data, rather than a list
pub fn parse_cirru(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match xs.first() {
    Some(Calcit::Str(s)) => match cirru_parser::parse(s) {
      Ok(nodes) => Ok(Calcit::CirruQuote(Cirru::List(nodes))),
      Err(e) => CalcitErr::err_str(
        CalcitErrKind::Syntax,
        format!("parse-cirru failed:\n{}", e.format_detailed(Some(s))),
      ),
    },
    Some(a) => {
      let msg = format!(
        "parse-cirru requires a string, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::ParseCirru).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    None => {
      let hint = format_proc_examples_hint(&CalcitProc::ParseCirru).unwrap_or_default();
      CalcitErr::err_str_with_hint(
        CalcitErrKind::Arity,
        "parse-cirru requires 1 argument, but received none".to_string(),
        hint,
      )
    }
  }
}

/// Internal helper building Result<T, String> for recoverable parser procs.
fn result_from_parse(result_type: &Calcit, parsed: Result<Calcit, String>) -> Result<Calcit, CalcitErr> {
  match parsed {
    Ok(value) => new_named_enum_value(&[result_type.to_owned(), Calcit::tag("ok"), value]),
    Err(message) => new_named_enum_value(&[result_type.to_owned(), Calcit::tag("err"), Calcit::new_str(message)]),
  }
}

/// Extract `(ResultEnumDef, String)` operands for `&try-parse-*` primitives.
fn extract_result_and_source<'a>(xs: &'a [Calcit], proc_name: &str) -> Result<(&'a Calcit, &'a str), CalcitErr> {
  if xs.len() != 2 {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Arity,
      format!("{proc_name} expected 2 arguments, got {}", xs.len()),
    ));
  }
  let [result_type @ Calcit::EnumDef(_), Calcit::Str(source)] = xs else {
    let msg = format!(
      "{proc_name} expected the Result enum definition and a string, but received: {} and {}",
      type_of(std::slice::from_ref(&xs[0]))?.lisp_str(),
      type_of(std::slice::from_ref(&xs[1]))?.lisp_str()
    );
    return Err(CalcitErr::use_str(CalcitErrKind::Type, msg));
  };
  Ok((result_type, source))
}

/// Parse Cirru text into an expression list wrapped as `Result<List<CirruNode>, String>`.
pub fn try_parse_cirru_list(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let (result_type, s) = extract_result_and_source(xs, "&try-parse-cirru-list")?;
  let parsed = cirru_parser::parse(s)
    .map(|nodes| cirru::cirru_to_calcit(&Cirru::List(nodes)))
    .map_err(|e| format!("parse-cirru-list failed:\n{}", e.format_detailed(Some(s))));
  result_from_parse(result_type, parsed)
}

/// Parse Cirru text into a `CirruQuote` wrapped as `Result<CirruQuote, String>`.
pub fn try_parse_cirru(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let (result_type, s) = extract_result_and_source(xs, "&try-parse-cirru")?;
  let parsed = cirru_parser::parse(s)
    .map(|nodes| Calcit::CirruQuote(Cirru::List(nodes)))
    .map_err(|e| format!("parse-cirru failed:\n{}", e.format_detailed(Some(s))));
  result_from_parse(result_type, parsed)
}

/// Parse Cirru EDN text into an open value wrapped as `Result<Dynamic, String>`.
pub fn try_parse_cirru_edn(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let (result_type, s) = extract_result_and_source(xs, "&try-parse-cirru-edn")?;
  let parsed = cirru_edn::parse(s)
    .map(|nodes| edn::edn_to_calcit(&nodes, &Calcit::Nil))
    .map_err(|e| format!("parse-cirru-edn failed:\n{e}"));
  result_from_parse(result_type, parsed)
}

fn edn_to_edn_value(edn_value_type: &Calcit, value: &cirru_edn::Edn) -> Result<Calcit, String> {
  match value {
    cirru_edn::Edn::Nil => new_named_enum_value(&[edn_value_type.to_owned(), Calcit::tag("nil")]).map_err(|err| err.msg),
    cirru_edn::Edn::Bool(b) => {
      new_named_enum_value(&[edn_value_type.to_owned(), Calcit::tag("bool"), Calcit::Bool(*b)]).map_err(|err| err.msg)
    }
    cirru_edn::Edn::Number(n) => {
      if !n.is_finite() {
        return Err(format!("edn:parse number must be finite, got: {n}"));
      }
      new_named_enum_value(&[edn_value_type.to_owned(), Calcit::tag("number"), Calcit::Number(*n)]).map_err(|err| err.msg)
    }
    cirru_edn::Edn::Str(s) => {
      new_named_enum_value(&[edn_value_type.to_owned(), Calcit::tag("string"), Calcit::Str(s.clone())]).map_err(|err| err.msg)
    }
    cirru_edn::Edn::Tag(t) => {
      new_named_enum_value(&[edn_value_type.to_owned(), Calcit::tag("tag"), Calcit::Str(t.arc_str())]).map_err(|err| err.msg)
    }
    cirru_edn::Edn::Symbol(s) => {
      new_named_enum_value(&[edn_value_type.to_owned(), Calcit::tag("symbol"), Calcit::Str(s.clone())]).map_err(|err| err.msg)
    }
    cirru_edn::Edn::List(xs) => {
      let mut items = Vec::with_capacity(xs.len());
      for item in xs.iter() {
        items.push(edn_to_edn_value(edn_value_type, item)?);
      }
      new_named_enum_value(&[edn_value_type.to_owned(), Calcit::tag("list"), Calcit::from(items)]).map_err(|err| err.msg)
    }
    cirru_edn::Edn::Set(xs) => {
      let mut items = rpds::HashTrieSet::new_sync();
      for item in xs.0.iter() {
        items.insert_mut(edn_to_edn_value(edn_value_type, item)?);
      }
      new_named_enum_value(&[edn_value_type.to_owned(), Calcit::tag("set"), Calcit::Set(items)]).map_err(|err| err.msg)
    }
    cirru_edn::Edn::Map(xs) => {
      let mut map = rpds::HashTrieMap::new_sync();
      for (k, v) in xs.0.iter() {
        map.insert_mut(edn_to_edn_value(edn_value_type, k)?, edn_to_edn_value(edn_value_type, v)?);
      }
      new_named_enum_value(&[edn_value_type.to_owned(), Calcit::tag("map"), Calcit::Map(map)]).map_err(|err| err.msg)
    }
    other => Err(format!("edn:parse unsupported Cirru EDN construct: {other}")),
  }
}

/// Parse Cirru EDN text into a closed nominal `Result<EdnValue, String>` without throwing exceptions.
pub fn try_parse_edn_value(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 3 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&try-parse-edn-value expected 3 arguments:", xs);
  }
  let [
    result_type @ Calcit::EnumDef(_),
    edn_value_type @ Calcit::EnumDef(_),
    Calcit::Str(content),
  ] = xs
  else {
    let msg = format!(
      "&try-parse-edn-value expected Result enum, EdnValue enum, and a string, but received: {}, {}, and {}",
      type_of(std::slice::from_ref(&xs[0]))?.lisp_str(),
      type_of(std::slice::from_ref(&xs[1]))?.lisp_str(),
      type_of(std::slice::from_ref(&xs[2]))?.lisp_str()
    );
    return CalcitErr::err_str(CalcitErrKind::Type, msg);
  };
  let parsed = cirru_edn::parse(content)
    .map_err(|err| format!("edn:parse expected valid Cirru EDN string, got parse error: {err}"))
    .and_then(|value| edn_to_edn_value(edn_value_type, &value));
  result_from_parse(result_type, parsed)
}

pub fn format_cirru(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let use_inline = match xs.get(1) {
    None => false,
    Some(Calcit::Bool(value)) => *value,
    Some(_) => return CalcitErr::err_str(CalcitErrKind::Type, "format-cirru requires a boolean inline option"),
  };
  match xs.first() {
    Some(a) => match cirru::calcit_data_to_cirru(a) {
      Ok(v) => {
        if let Cirru::List(ys) = v {
          Ok(Calcit::Str(cirru_parser::format(&ys, use_inline.into())?.into()))
        } else {
          CalcitErr::err_str(
            CalcitErrKind::Type,
            format!("format-cirru expected a list for Cirru formatting, but received: {v}"),
          )
        }
      }
      Err(e) => CalcitErr::err_str(CalcitErrKind::Syntax, format!("format-cirru failed: {e}")),
    },
    None => CalcitErr::err_str(CalcitErrKind::Arity, "format-cirru expected 1 argument, but received none"),
  }
}

pub fn format_cirru_one_liner(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match xs.first() {
    Some(a @ Calcit::List(_)) => match cirru::calcit_data_to_cirru(a) {
      Ok(v) => {
        // Format the expression directly
        match cirru_parser::format_expr_one_liner(&v) {
          Ok(s) => Ok(Calcit::Str(s.into())),
          Err(e) => CalcitErr::err_str(CalcitErrKind::Syntax, format!("format-cirru-one-liner failed: {e}")),
        }
      }
      Err(e) => CalcitErr::err_str(CalcitErrKind::Syntax, format!("format-cirru-one-liner failed: {e}")),
    },
    Some(a) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("format-cirru-one-liner expected a list for Cirru formatting, but received: {a}"),
    ),
    None => {
      let hint = format_proc_examples_hint(&CalcitProc::FormatCirruOneLiner).unwrap_or_default();
      CalcitErr::err_str_with_hint(
        CalcitErrKind::Arity,
        "format-cirru-one-liner requires 1 argument, but received none".to_string(),
        hint,
      )
    }
  }
}

pub fn format_cirru_edn(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match xs.first() {
    Some(a) => {
      let use_inline = match xs.get(1) {
        None => true,
        Some(Calcit::Bool(value)) => *value,
        Some(_) => return CalcitErr::err_str(CalcitErrKind::Type, "format-cirru-edn requires a boolean inline option"),
      };
      let raw = edn::calcit_to_edn(a)?;
      Ok(Calcit::Str(
        cirru_edn::format(&edn::sanitize_edn_for_format(&raw), use_inline)?.into(),
      ))
    }
    None => {
      let hint = format_proc_examples_hint(&CalcitProc::FormatCirruEdn).unwrap_or_default();
      CalcitErr::err_str_with_hint(
        CalcitErrKind::Arity,
        "format-cirru-edn requires 1 argument, but received none".to_string(),
        hint,
      )
    }
  }
}

pub fn cirru_quote_to_list(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&cirru-quote:to-list expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::CirruQuote(ys @ Cirru::List(_)) => Ok(cirru_to_calcit(ys)),
    Calcit::CirruQuote(Cirru::Leaf(token)) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!(
        "&cirru-quote:to-list requires a list root, but received the leaf `{token}`; use .to-list for Option<List> or .leaf-text for the token"
      ),
    ),
    a => {
      let msg = format!(
        "&cirru-quote:to-list requires a Cirru quote, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeCirruQuoteToList).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn cirru_quote_leaf_text(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&cirru-quote:leaf-text expected 1 argument, but received:",
      xs,
    );
  }
  match &xs[0] {
    Calcit::CirruQuote(Cirru::Leaf(token)) => Ok(Calcit::Str(token.to_owned())),
    Calcit::CirruQuote(Cirru::List(_)) => CalcitErr::err_str(
      CalcitErrKind::Type,
      "&cirru-quote:leaf-text requires a leaf root, but received a list; use .leaf-text for Option<String>".to_owned(),
    ),
    a => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!(
        "&cirru-quote:leaf-text requires a Cirru quote, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      ),
    ),
  }
}

/// missing location for a dynamic symbol
pub fn turn_symbol(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "turn-symbol expected 1 argument, but received:", xs);
  }
  let info = Arc::new(CalcitSymbolInfo {
    at_ns: calcit::GEN_NS.into(),
    at_def: calcit::GENERATED_DEF.into(),
  });
  match &xs[0] {
    Calcit::Str(s) => Ok(Calcit::Symbol {
      sym: s.to_owned(),
      info,
      location: None,
    }),
    Calcit::Tag(s) => Ok(Calcit::Symbol {
      sym: s.arc_str(),
      info,
      location: None,
    }),
    a @ Calcit::Symbol { .. } => Ok(a.to_owned()),
    a => {
      let msg = format!(
        "turn-symbol cannot convert to symbol: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::TurnSymbol).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn turn_tag(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "turn-tag expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Str(s) => Ok(Calcit::tag(s)),
    Calcit::Tag(s) => Ok(Calcit::Tag(s.to_owned())),
    Calcit::Symbol { sym, .. } => Ok(Calcit::tag(sym)),
    a => {
      let msg = format!("turn-tag cannot convert to tag: {}", type_of(std::slice::from_ref(a))?.lisp_str());
      let hint = format_proc_examples_hint(&CalcitProc::TurnTag).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn new_enum_value(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.is_empty() {
    let msg = format!(
      "anonymous enum requires at least 1 argument (tag), but received: {} arguments",
      xs.len()
    );
    CalcitErr::err_str(CalcitErrKind::Arity, msg)
  } else {
    let extra: Vec<Calcit> = if xs.len() == 1 {
      vec![]
    } else {
      let mut ys: Vec<Calcit> = Vec::with_capacity(xs.len() - 1);
      for item in xs.iter().skip(1) {
        ys.push(item.to_owned());
      }
      ys
    };
    Ok(Calcit::Enum(CalcitEnumValue {
      tag: Arc::new(xs[0].to_owned()),
      extra: extra.into(),
      sum_type: None,
    }))
  }
}

pub fn new_named_enum_value(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() < 2 {
    CalcitErr::err_str(
      CalcitErrKind::Arity,
      format!("%:: expected at least 2 arguments, but received: {}", CalcitList::from(xs)),
    )
  } else {
    let enum_value = xs[0].to_owned();
    match enum_value {
      Calcit::Struct(enum_struct) => {
        let enum_proto = match CalcitEnumDef::from_struct(enum_struct) {
          Ok(proto) => proto,
          Err(msg) => {
            return CalcitErr::err_str(CalcitErrKind::Type, format!("%:: expected a valid enum prototype, but {msg}"));
          }
        };

        let tag_value = &xs[1];
        let tag_name = match tag_value {
          Calcit::Tag(t) => t.ref_str(),
          other => {
            let msg = format!(
              "%:: requires a tag, but received: {}",
              type_of(std::slice::from_ref(other))?.lisp_str()
            );
            let hint = format_proc_examples_hint(&CalcitProc::NativeNamedEnumNew).unwrap_or_default();
            return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
          }
        };

        match enum_proto.find_variant_by_name(tag_name) {
          Some(variant) => {
            let payload_count = xs.len() - 2;
            let expected_arity = variant.arity();
            let mut bindings = std::collections::HashMap::new();
            if payload_count != expected_arity {
              return CalcitErr::err_str(
                CalcitErrKind::Arity,
                format!("enum variant `{tag_name}` expects {expected_arity} payload(s), but received: {payload_count}"),
              );
            }
            // Validate payload types against enum variant type annotations
            for (idx, (payload, expected_type)) in xs.iter().skip(2).zip(variant.payload_types().iter()).enumerate() {
              // Payload types are written in the enum's own namespace, so a short
              // name such as `Key` must resolve there, not at the call site.
              let expected_type = &qualify_in_definition_namespace(expected_type.clone(), enum_proto.definition_ref());
              if !matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic)
                && !value_matches_type_annotation(payload, expected_type)
              {
                return CalcitErr::err_str(
                  CalcitErrKind::Type,
                  format!(
                    "%:: enum `{}::{}` payload {} expects type `{}`, but received `{}` ({})",
                    enum_proto.name(),
                    tag_name,
                    idx + 1,
                    expected_type.to_brief_string(),
                    brief_type_of_value(payload),
                    payload.lisp_str()
                  ),
                );
              }
              collect_runtime_type_bindings(payload, expected_type.as_ref(), &mut bindings);
            }
            if let Err(msg) = validate_runtime_generic_where_bounds(&bindings, enum_proto.where_bounds()) {
              return CalcitErr::err_str(
                CalcitErrKind::Type,
                format!("%:: failed generic where-bound validation for enum `{}`: {msg}", enum_proto.name()),
              );
            }
          }
          None => {
            return CalcitErr::err_str(
              CalcitErrKind::Type,
              format!("enum `{}` does not have variant `{}`", enum_proto.name(), tag_name),
            );
          }
        }

        let extra: Vec<Calcit> = xs.iter().skip(2).cloned().collect();
        Ok(Calcit::Enum(CalcitEnumValue {
          tag: Arc::new(xs[1].to_owned()),
          extra: extra.into(),
          sum_type: Some(Arc::new(enum_proto)),
        }))
      }
      Calcit::EnumDef(enum_def) => {
        let enum_proto = enum_def;

        let tag_value = &xs[1];
        let tag_name = match tag_value {
          Calcit::Tag(t) => t.ref_str(),
          other => {
            let msg = format!(
              "%:: requires a tag, but received: {}",
              type_of(std::slice::from_ref(other))?.lisp_str()
            );
            let hint = format_proc_examples_hint(&CalcitProc::NativeNamedEnumNew).unwrap_or_default();
            return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
          }
        };

        match enum_proto.find_variant_by_name(tag_name) {
          Some(variant) => {
            let payload_count = xs.len() - 2;
            let expected_arity = variant.arity();
            let mut bindings = std::collections::HashMap::new();
            if payload_count != expected_arity {
              return CalcitErr::err_str(
                CalcitErrKind::Arity,
                format!("enum variant `{tag_name}` expects {expected_arity} payload(s), but received: {payload_count}"),
              );
            }
            // Validate payload types against enum variant type annotations
            for (idx, (payload, expected_type)) in xs.iter().skip(2).zip(variant.payload_types().iter()).enumerate() {
              // Payload types are written in the enum's own namespace, so a short
              // name such as `Key` must resolve there, not at the call site.
              let expected_type = &qualify_in_definition_namespace(expected_type.clone(), enum_proto.definition_ref());
              if !matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic)
                && !value_matches_type_annotation(payload, expected_type)
              {
                return CalcitErr::err_str(
                  CalcitErrKind::Type,
                  format!(
                    "%:: enum `{}::{}` payload {} expects type `{}`, but received `{}` ({})",
                    enum_proto.name(),
                    tag_name,
                    idx + 1,
                    expected_type.to_brief_string(),
                    brief_type_of_value(payload),
                    payload.lisp_str()
                  ),
                );
              }
              collect_runtime_type_bindings(payload, expected_type.as_ref(), &mut bindings);
            }
            if let Err(msg) = validate_runtime_generic_where_bounds(&bindings, enum_proto.where_bounds()) {
              return CalcitErr::err_str(
                CalcitErrKind::Type,
                format!("%:: failed generic where-bound validation for enum `{}`: {msg}", enum_proto.name()),
              );
            }
          }
          None => {
            return CalcitErr::err_str(
              CalcitErrKind::Type,
              format!("enum `{}` does not have variant `{}`", enum_proto.name(), tag_name),
            );
          }
        }

        let extra: Vec<Calcit> = xs.iter().skip(2).cloned().collect();
        Ok(Calcit::Enum(CalcitEnumValue {
          tag: Arc::new(xs[1].to_owned()),
          extra: extra.into(),
          sum_type: Some(enum_proto),
        }))
      }
      other => CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("%:: expected an EnumDef as prototype, but received: {other}"),
      ),
    }
  }
}

/// Get the enum definition from an enum value
pub fn enum_definition(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&enum:definition expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Enum(enum_value) => match &enum_value.sum_type {
      Some(enum_proto) => option_value::some(Calcit::EnumDef(enum_proto.clone())),
      None => option_value::none(),
    },
    a => {
      let msg = format!(
        "&enum:definition requires an enum value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeEnumDefinition).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

/// Apply the same method contract restrictions to static declarations and runtime metadata.
fn validate_trait_method_signature(method_type: &CalcitTypeAnnotation, type_form: &Calcit) -> Result<(), CalcitErr> {
  fn contains_dynamic(annotation: &CalcitTypeAnnotation) -> bool {
    use CalcitTypeAnnotation as T;
    match annotation {
      T::Dynamic => true,
      T::List(inner) | T::Set(inner) | T::Ref(inner, _) | T::Variadic(inner) | T::Nullable(inner, _) => contains_dynamic(inner),
      T::Map(k, v) => contains_dynamic(k) || contains_dynamic(v),
      T::Fn(info) => {
        info.arg_types.iter().any(|t| contains_dynamic(t))
          || info.rest_type.as_ref().is_some_and(|t| contains_dynamic(t))
          || contains_dynamic(info.return_type.as_ref())
      }
      T::Struct(_, args) | T::Enum(_, args) | T::TypeRef(_, args) | T::Tuple(args) => args.iter().any(|t| contains_dynamic(t)),
      _ => false,
    }
  }

  if matches!(method_type, CalcitTypeAnnotation::Dynamic) {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("&trait::new does not allow Dynamic in method signatures, use :fn (DynFn) if needed: {type_form}"),
    ));
  }
  if !matches!(method_type, CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn) {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!(
        "&trait::new expects method type to be :fn or a typed fn schema like (:: :fn ({{}} (:args ...) (:return ...))), but received: {type_form}"
      ),
    ));
  }
  if matches!(method_type, CalcitTypeAnnotation::Fn(_)) && contains_dynamic(method_type) {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("&trait::new does not allow Dynamic inside method signatures: {type_form}"),
    ));
  }
  Ok(())
}

/// Qualify quoted short type names in a trait member type that name a
/// definition visible from their namespace (same namespace or `:refer`
/// import). A trait declares no generic binders, so such a name is a nominal
/// reference; leaving it unqualified would parse it as an unbound type
/// variable and lose the field's declared trait. Names that resolve to no
/// definition, builtin types and slots are kept as written, and `Fn`/`Macro`
/// schemas are left to the schema parser because they bind their own
/// `:generics`.
/// Inside a `deftrait` method signature, `Self` is the implicit receiver type
/// parameter: a compact `Fn` schema that mentions `Self` without declaring it
/// gets `Self` added to its `(:generics …)` clause (or a new clause). Other
/// forms are returned unchanged.
pub(crate) fn with_implicit_self_generic(form: &Calcit) -> Calcit {
  fn is_self_symbol(item: &Calcit) -> bool {
    matches!(item, Calcit::Symbol { sym, .. } if sym.trim_start_matches('\'') == "Self")
  }
  fn mentions_self(form: &Calcit) -> bool {
    match form {
      Calcit::List(list) => list.iter().any(mentions_self),
      Calcit::Symbol { sym, .. } => {
        let stripped = sym.trim_start_matches('\'');
        stripped == "Self" || stripped.starts_with("Self::")
      }
      _ => false,
    }
  }
  fn is_quote_head(head: &Calcit) -> bool {
    match head {
      Calcit::Syntax(CalcitSyntax::Quote, _) => true,
      Calcit::Symbol { sym, .. } => sym.as_ref() == "quote",
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == "quote",
      _ => false,
    }
  }
  fn is_fn_head(item: &Calcit) -> bool {
    match item {
      Calcit::Symbol { sym, .. } => sym.trim_start_matches('\'') == "Fn",
      Calcit::List(list) => list.len() == 2 && list.first().is_some_and(is_quote_head) && list.get(1).is_some_and(is_fn_head),
      _ => false,
    }
  }
  fn is_tuple_head(item: &Calcit) -> bool {
    match item {
      Calcit::Proc(CalcitProc::NativeEnum) => true,
      Calcit::Symbol { sym, .. } => sym.as_ref() == "::",
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == "::",
      _ => false,
    }
  }
  fn is_map_head(item: &Calcit) -> bool {
    match item {
      Calcit::Proc(CalcitProc::NativeMap) => true,
      Calcit::Symbol { sym, .. } => sym.as_ref() == "{}",
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == "{}",
      _ => false,
    }
  }
  // `Self`, `'Self` or `(quote Self)`.
  fn names_self(item: &Calcit) -> bool {
    match item {
      Calcit::List(list) => list.len() == 2 && list.first().is_some_and(is_quote_head) && list.get(1).is_some_and(is_self_symbol),
      other => is_self_symbol(other),
    }
  }
  fn quoted_self_like(form: &Calcit) -> Option<Calcit> {
    match form {
      Calcit::Symbol { .. } if names_self(form) => Some(form.to_owned()),
      Calcit::List(list) if names_self(form) => Some(Calcit::List(list.to_owned())),
      Calcit::List(list) => list.iter().find_map(quoted_self_like),
      _ => None,
    }
  }
  fn is_list_head(item: &Calcit) -> bool {
    match item {
      Calcit::Proc(CalcitProc::List) => true,
      Calcit::Symbol { sym, .. } => sym.as_ref() == "[]",
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == "[]",
      _ => false,
    }
  }
  fn is_schema_generics_entry(item: &Calcit) -> bool {
    matches!(
      item,
      Calcit::List(pair)
        if pair.len() >= 2 && pair.first().is_some_and(|key| CalcitTypeAnnotation::schema_key_matches(key, "generics"))
    )
  }
  fn is_generics_clause(item: &Calcit) -> bool {
    matches!(item, Calcit::List(clause) if matches!(clause.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "generics"))
  }
  fn self_symbol_like(form: &Calcit) -> Option<Calcit> {
    match form {
      Calcit::Symbol { info, location, .. } => Some(Calcit::Symbol {
        sym: Arc::from("Self"),
        info: info.to_owned(),
        location: location.to_owned(),
      }),
      Calcit::List(list) => list.iter().find_map(self_symbol_like),
      _ => None,
    }
  }
  let Calcit::List(list) = form else {
    return form.to_owned();
  };
  if list.len() == 2 && list.first().is_some_and(is_quote_head) {
    return match list.get(1) {
      Some(inner @ Calcit::List(_)) => Calcit::from(vec![list[0].to_owned(), with_implicit_self_generic(inner)]),
      _ => form.to_owned(),
    };
  }
  if !mentions_self(form) {
    return form.to_owned();
  }
  // Canonical `(:: 'Fn ({} (:args …) (:return …) (:generics ([] 'T))))`.
  if list.len() == 3
    && list.first().is_some_and(is_tuple_head)
    && list.get(1).is_some_and(is_fn_head)
    && let Some(Calcit::List(map)) = list.get(2)
    && map.first().is_some_and(is_map_head)
  {
    let Some(self_item) = quoted_self_like(form) else {
      return form.to_owned();
    };
    let mut entries: Vec<Calcit> = map.iter().cloned().collect();
    let generics_index = entries.iter().position(is_schema_generics_entry);
    match generics_index {
      Some(index) => {
        let Calcit::List(entry) = &entries[index] else { unreachable!() };
        let Some(Calcit::List(names)) = entry.get(1) else {
          return form.to_owned();
        };
        if names.iter().any(names_self) {
          return form.to_owned();
        }
        let mut name_items: Vec<Calcit> = names.iter().cloned().collect();
        let insert_at = usize::from(names.first().is_some_and(is_list_head));
        name_items.insert(insert_at, self_item);
        let mut updated_entry: Vec<Calcit> = entry.iter().cloned().collect();
        updated_entry[1] = Calcit::from(name_items);
        entries[index] = Calcit::from(updated_entry);
      }
      None => {
        let list_head = Calcit::Proc(CalcitProc::List);
        entries.push(Calcit::from(vec![
          Calcit::tag("generics"),
          Calcit::from(vec![list_head, self_item]),
        ]));
      }
    }
    return Calcit::from(vec![list[0].to_owned(), list[1].to_owned(), Calcit::from(entries)]);
  }
  // A schema map without the `:: 'Fn` wrapper, as a `hint-fn` body carries it:
  // `({} (:args …) (:return …) (:generics ([] 'T)))`.
  if list.first().is_some_and(is_map_head) {
    let Some(self_symbol) = self_symbol_like(form) else {
      return form.to_owned();
    };
    let mut entries: Vec<Calcit> = list.iter().cloned().collect();
    match entries.iter().position(is_schema_generics_entry) {
      Some(index) => {
        let Calcit::List(entry) = &entries[index] else { unreachable!() };
        let Some(Calcit::List(names)) = entry.get(1) else {
          return form.to_owned();
        };
        if names.iter().any(names_self) {
          return form.to_owned();
        }
        let mut name_items: Vec<Calcit> = names.iter().cloned().collect();
        let insert_at = usize::from(names.first().is_some_and(is_list_head));
        name_items.insert(insert_at, self_symbol);
        let mut updated_entry: Vec<Calcit> = entry.iter().cloned().collect();
        updated_entry[1] = Calcit::from(name_items);
        entries[index] = Calcit::from(updated_entry);
      }
      None => {
        let list_head = Calcit::Proc(CalcitProc::List);
        entries.push(Calcit::from(vec![
          Calcit::tag("generics"),
          Calcit::from(vec![list_head, self_symbol]),
        ]));
      }
    }
    return Calcit::from(entries);
  }
  if !list.first().is_some_and(is_fn_head) {
    return form.to_owned();
  }
  let Some(self_symbol) = self_symbol_like(form) else {
    return form.to_owned();
  };
  let mut items: Vec<Calcit> = list.iter().cloned().collect();
  if let Some(index) = items.iter().position(is_generics_clause) {
    let Calcit::List(clause) = &items[index] else { unreachable!() };
    if clause.iter().skip(1).any(is_self_symbol) {
      return form.to_owned();
    }
    let mut clause_items: Vec<Calcit> = clause.iter().cloned().collect();
    clause_items.insert(1, self_symbol);
    items[index] = Calcit::from(clause_items);
  } else {
    items.push(Calcit::from(vec![Calcit::tag("generics"), self_symbol]));
  }
  Calcit::from(items)
}

/// Inside a `defimpl Type Trait` method value, a body `hint-fn` describes the
/// implementing type: `Self` is its implicit receiver binder, so the hint
/// schema gets `Self` added to `(:generics …)` exactly as `deftrait` method
/// signatures do. Other forms and hints are returned unchanged.
pub(crate) fn with_implicit_self_generic_in_method_hint(form: &Calcit) -> Calcit {
  fn is_named_head(item: &Calcit, name: &str) -> bool {
    match item {
      Calcit::Symbol { sym, info, .. } => {
        let stripped = sym.trim_start_matches('\'');
        if stripped == name {
          return true;
        }
        let Some((prefix, def)) = stripped.split_once('/') else {
          return false;
        };
        if def != name {
          return false;
        }
        if prefix == calcit::CORE_NS {
          return true;
        }
        if let Some(target_ns) = program::lookup_ns_target_in_import(&info.at_ns, prefix) {
          return target_ns.as_ref() == calcit::CORE_NS;
        }
        prefix == "core" && !program::has_def_code("core", def)
      }
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == name,
      _ => false,
    }
  }
  fn is_defn_head(item: &Calcit) -> bool {
    matches!(item, Calcit::Syntax(CalcitSyntax::Defn, _)) || is_named_head(item, "defn")
  }
  fn is_hint_fn_head(item: &Calcit) -> bool {
    matches!(item, Calcit::Syntax(CalcitSyntax::HintFn, _)) || is_named_head(item, "hint-fn")
  }
  let Calcit::List(list) = form else {
    return form.to_owned();
  };
  let body_start = if list.first().is_some_and(|head| is_named_head(head, "fn")) {
    2
  } else if list.first().is_some_and(is_defn_head) {
    3
  } else {
    return form.to_owned();
  };
  let mut items: Vec<Calcit> = list.iter().cloned().collect();
  for item in items.iter_mut().skip(body_start) {
    let Calcit::List(hint) = item else {
      continue;
    };
    if hint.len() < 2 || !hint.first().is_some_and(is_hint_fn_head) {
      continue;
    }
    let last = hint.len() - 1;
    let schema = with_implicit_self_generic(hint.get(last).expect("hint-fn has a schema"));
    let mut hint_items: Vec<Calcit> = hint.iter().cloned().collect();
    hint_items[last] = schema;
    *item = Calcit::from(hint_items);
  }
  Calcit::from(items)
}

pub(crate) fn qualify_trait_member_type_form(form: &Calcit, fallback_ns: &str) -> Calcit {
  fn qualify_name(name: &str, info: &CalcitSymbolInfo, fallback_ns: &str) -> Option<String> {
    if name.is_empty()
      || name.contains('/')
      || name.contains("::")
      || name.starts_with('*')
      || !name.chars().next().is_some_and(|ch| ch.is_ascii_alphabetic())
      || CalcitTypeAnnotation::is_builtin_type_symbol_name(name)
    {
      return None;
    }
    let ns = if info.at_ns.is_empty() { fallback_ns } else { info.at_ns.as_ref() };
    if ns.is_empty() {
      return None;
    }
    if program::has_def_code(ns, name) {
      Some(format!("{ns}/{name}"))
    } else {
      program::lookup_def_target_in_import(ns, name)
        .map(|target| format!("{target}/{name}"))
        .or_else(|| program::has_def_code(calcit::CORE_NS, name).then(|| format!("{}/{name}", calcit::CORE_NS)))
    }
  }
  fn is_quote_head(head: &Calcit) -> bool {
    match head {
      Calcit::Syntax(CalcitSyntax::Quote, _) => true,
      Calcit::Symbol { sym, .. } => sym.as_ref() == "quote",
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == "quote",
      _ => false,
    }
  }
  // Matches `Fn`, `'Fn` and `(quote Fn)` (likewise `Macro`).
  fn is_callable_schema_head(item: &Calcit) -> bool {
    match item {
      Calcit::Symbol { sym, .. } => matches!(sym.trim_start_matches('\''), "Fn" | "Macro"),
      Calcit::List(list) => {
        list.len() == 2 && list.first().is_some_and(is_quote_head) && list.get(1).is_some_and(is_callable_schema_head)
      }
      _ => false,
    }
  }
  // `::` heads the canonical `(:: 'Fn …)` schema encoding.
  fn is_tuple_head(item: &Calcit) -> bool {
    match item {
      Calcit::Proc(CalcitProc::NativeEnum) => true,
      Calcit::Symbol { sym, .. } => sym.as_ref() == "::",
      Calcit::Import(CalcitImport { ns, def, .. }) => &**ns == calcit::CORE_NS && &**def == "::",
      _ => false,
    }
  }
  // Only the schema head decides: `(Box Fn)` applies `Box` to a `Fn` argument.
  fn is_callable_schema_form(list: &CalcitList) -> bool {
    match list.first() {
      Some(head) if is_callable_schema_head(head) => true,
      Some(head) if is_tuple_head(head) => list.get(1).is_some_and(is_callable_schema_head),
      _ => false,
    }
  }
  fn qualified_symbol_name(sym: &str, info: &CalcitSymbolInfo, fallback_ns: &str) -> Option<Arc<str>> {
    let stripped = sym.trim_start_matches('\'');
    let quotes = &sym[..sym.len() - stripped.len()];
    if quotes.len() > 1 {
      return None;
    }
    qualify_name(stripped, info, fallback_ns).map(|qualified| Arc::from(format!("{quotes}{qualified}")))
  }
  // Inside `quote`, bare symbols are type names too, e.g. `quote $ Box Fn`.
  fn walk(form: &Calcit, fallback_ns: &str, quoted: bool) -> Calcit {
    match form {
      Calcit::Symbol { sym, info, location } if quoted || sym.starts_with('\'') => qualified_symbol_name(sym, info, fallback_ns)
        .map(|qualified| Calcit::Symbol {
          sym: qualified,
          info: info.to_owned(),
          location: location.to_owned(),
        })
        .unwrap_or_else(|| form.to_owned()),
      // Compact `(Fn …)` and canonical `(:: 'Fn …)` schemas, possibly quoted.
      Calcit::List(list) if is_callable_schema_form(list) => form.to_owned(),
      Calcit::List(list) if list.len() == 2 && list.first().is_some_and(is_quote_head) => match list.get(1) {
        Some(inner @ (Calcit::Symbol { .. } | Calcit::List(_))) => {
          Calcit::from(vec![list[0].to_owned(), walk(inner, fallback_ns, true)])
        }
        _ => form.to_owned(),
      },
      Calcit::List(list) => Calcit::from(list.iter().map(|item| walk(item, fallback_ns, quoted)).collect::<Vec<_>>()),
      _ => form.to_owned(),
    }
  }
  walk(&with_implicit_self_generic(form), fallback_ns, false)
}

/// Preserve quoted type syntax while sharing parsing and validation across both phases.
pub(crate) fn parse_trait_method_signature(name: &str, type_form: &Calcit) -> Result<Arc<CalcitTypeAnnotation>, CalcitErr> {
  fn normalize_type_form(form: &Calcit) -> Calcit {
    match form {
      Calcit::List(list) => {
        let mut items: Vec<Calcit> = list.iter().map(normalize_type_form).collect();
        let is_list_literal = matches!(items.first(), Some(Calcit::Proc(CalcitProc::List)))
          || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "[]");
        if is_list_literal {
          items.remove(0);
        }
        Calcit::List(Arc::new(CalcitList::from(items.as_slice())))
      }
      Calcit::Enum(enum_value) => {
        let tag = enum_value.tag.to_owned();
        let extra = enum_value.extra.to_owned();
        let sum_type = enum_value.sum_type.to_owned();
        Calcit::Enum(CalcitEnumValue { tag, extra, sum_type })
      }
      _ => form.to_owned(),
    }
  }

  let type_form_value = match type_form {
    Calcit::CirruQuote(ys) => cirru_to_calcit(ys),
    _ => type_form.to_owned(),
  };
  let type_form_value = qualify_trait_member_type_form(&normalize_type_form(&type_form_value), "");
  let method_type = calcit::with_type_annotation_warning_context(format!("&trait::new:{name}"), || {
    CalcitTypeAnnotation::parse_type_annotation_form(&type_form_value)
  });
  validate_trait_method_signature(&method_type, &type_form_value)?;
  Ok(method_type)
}

pub fn trait_new(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if !(2..=4).contains(&xs.len()) {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&trait::new expected 2 to 4 arguments, but received:", xs);
  }
  let name = match &xs[0] {
    Calcit::Symbol { sym, .. } => cirru_edn::EdnTag::new(sym.as_ref()),
    Calcit::Tag(tag) => tag.to_owned(),
    other => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&trait::new expects a tag/symbol as name, but received: {other}"),
      );
    }
  };
  let (methods, method_types) = match &xs[1] {
    Calcit::List(list) => {
      let mut items = Vec::with_capacity(list.len());
      let mut types = Vec::with_capacity(list.len());
      for item in list.iter() {
        match item {
          Calcit::List(entry) => {
            if entry.len() != 2 {
              return CalcitErr::err_str(
                CalcitErrKind::Type,
                format!("&trait::new expects (method type) pairs, but received: {item}"),
              );
            }
            let name = match entry.first().unwrap() {
              Calcit::Tag(tag) => tag.to_owned(),
              Calcit::Symbol { sym, .. } => cirru_edn::EdnTag::new(sym.as_ref()),
              other => {
                return CalcitErr::err_str(
                  CalcitErrKind::Type,
                  format!("&trait::new expects method names as tags/symbols, but received: {other}"),
                );
              }
            };
            let method_type = parse_trait_method_signature(name.ref_str(), entry.get(1).unwrap())?;
            items.push(name);
            types.push(method_type);
          }
          Calcit::Tag(_) | Calcit::Symbol { .. } => {
            return CalcitErr::err_str(
              CalcitErrKind::Type,
              format!("&trait::new expects (method type) pairs, but received method name without type: {item}"),
            );
          }
          other => {
            return CalcitErr::err_str(
              CalcitErrKind::Type,
              format!("&trait::new expects (method type) pairs, but received: {other}"),
            );
          }
        }
      }
      (items, types)
    }
    other => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&trait::new expects a list of method specs, but received: {other}"),
      );
    }
  };

  let mut trait_def = CalcitTrait::new_runtime(name, methods, method_types);
  if let Some(assoc_form) = xs.get(3) {
    let assoc_types = trait_associated_types_from_value(assoc_form, &trait_def.name)?;
    trait_def = trait_def.with_associated_types(assoc_types).map_err(|message| {
      let mut error = CalcitErr::use_str(CalcitErrKind::Type, message);
      error.code = Some(String::from("E_TRAIT_ASSOC_TYPE_UNKNOWN"));
      error
    })?;
  }
  if let Some(requires_form) = xs.get(2) {
    let requires = trait_requires_from_value(requires_form, &trait_def.name)?;
    trait_def = trait_def.with_requires(requires).map_err(trait_requires_error)?;
  }
  validate_trait_self_assoc_projections(&trait_def)?;
  Ok(Calcit::Trait(Arc::new(trait_def)))
}

fn trait_associated_types_from_value(
  form: &Calcit,
  name: &cirru_edn::EdnTag,
) -> Result<Vec<crate::calcit::CalcitAssociatedTypeDecl>, CalcitErr> {
  let Calcit::List(items) = form else {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("trait {name} expects its associated types as a list of names, but received: {form}"),
    ));
  };
  items
    .iter()
    .map(|item| match item {
      Calcit::Tag(tag) => Ok(crate::calcit::CalcitAssociatedTypeDecl::simple(tag.to_owned())),
      Calcit::Symbol { sym, .. } => Ok(crate::calcit::CalcitAssociatedTypeDecl::simple(cirru_edn::EdnTag::new(
        sym.trim_start_matches('\''),
      ))),
      Calcit::List(parts) if parts.len() >= 2 => {
        let assoc_name = match parts.first().unwrap() {
          Calcit::Tag(tag) => tag.to_owned(),
          Calcit::Symbol { sym, .. } => cirru_edn::EdnTag::new(sym.trim_start_matches('\'')),
          other => {
            return Err(CalcitErr::use_str(
              CalcitErrKind::Type,
              format!("trait {name}: GAT associated type name must be a tag or symbol, but received: {other}"),
            ));
          }
        };
        let mut params = Vec::with_capacity(parts.len() - 1);
        for part in parts.iter().skip(1) {
          let param = match part {
            Calcit::Tag(tag) => tag.ref_str().to_owned(),
            Calcit::Symbol { sym, .. } => sym.trim_start_matches('\'').to_owned(),
            other => {
              return Err(CalcitErr::use_str(
                CalcitErrKind::Type,
                format!("trait {name}: GAT associated type parameter must be a tag or symbol, but received: {other}"),
              ));
            }
          };
          params.push(Arc::from(param));
        }
        Ok(crate::calcit::CalcitAssociatedTypeDecl::generic(assoc_name, params))
      }
      other => Err(CalcitErr::use_str(
        CalcitErrKind::Type,
        format!("trait {name}: each associated type must be a tag, symbol, or (Name Param...), but received: {other}"),
      )),
    })
    .collect()
}

pub(crate) fn validate_trait_self_assoc_projections(trait_def: &CalcitTrait) -> Result<(), CalcitErr> {
  for (method, method_type) in trait_def.methods.iter().zip(trait_def.method_types.iter()) {
    let mut bad: Option<String> = None;
    method_type.walk_components(&mut |node| {
      if bad.is_some() {
        return false;
      }
      if let CalcitTypeAnnotation::AssocType(base, assoc, args) = node
        && matches!(base.as_ref(), CalcitTypeAnnotation::TypeVar(v) if crate::calcit::type_annotation::source_type_variable(v) == "Self")
      {
        match trait_def.reachable_associated_type_decl(assoc.ref_str()) {
          None => {
            bad = Some(format!(
              "trait {} method `.{}` projects unknown associated type `Self::{}` (declare `(:types {})` on {} or a required parent trait)",
              trait_def.origin_label(),
              method.ref_str(),
              assoc.ref_str(),
              assoc.ref_str(),
              trait_def.origin_label()
            ));
            return false;
          }
          Some(decl) if decl.arity() != args.len() => {
            bad = Some(format!(
              "trait {} method `.{}` projects `Self::{}` with {} type argument(s), but trait declares {} type parameter(s)",
              trait_def.origin_label(),
              method.ref_str(),
              assoc.ref_str(),
              args.len(),
              decl.arity()
            ));
            return false;
          }
          Some(_) => {}
        }
      }
      true
    });
    if let Some(message) = bad {
      let mut error = CalcitErr::use_str(CalcitErrKind::Type, message);
      error.code = Some(String::from("E_TRAIT_ASSOC_TYPE_UNKNOWN"));
      return Err(error);
    }
  }
  Ok(())
}

fn trait_requires_error(message: String) -> CalcitErr {
  let mut error = CalcitErr::use_str(CalcitErrKind::Type, message);
  error.code = Some(String::from("E_TRAIT_REQUIRES"));
  error
}

/// Read the evaluated `requires` list of a trait declaration.
fn trait_requires_from_value(form: &Calcit, name: &cirru_edn::EdnTag) -> Result<Vec<Arc<CalcitTrait>>, CalcitErr> {
  let Calcit::List(items) = form else {
    return Err(trait_requires_error(format!(
      "trait {name} expects its requires entries as a list of traits, but received: {form}"
    )));
  };
  items
    .iter()
    .map(|item| match item {
      Calcit::Trait(parent) => Ok(parent.to_owned()),
      other => Err(trait_requires_error(format!(
        "trait {name}: each requires entry must be a trait, but received: {other}"
      ))),
    })
    .collect()
}

fn collect_trait_impls(xs: &[Calcit], proc_name: &str) -> Result<Vec<Arc<CalcitImpl>>, CalcitErr> {
  let mut traits: Vec<Arc<CalcitImpl>> = Vec::with_capacity(xs.len());
  for item in xs {
    match item {
      Calcit::Impl(imp) => traits.push(imp.to_owned()),
      other => {
        return Err(CalcitErr::use_str(
          CalcitErrKind::Type,
          format!("{proc_name} expects trait impls as impls, but received: {other}"),
        ));
      }
    }
  }
  Ok(traits)
}

/// After attachment, reject duplicate nominal trait origins and verify every
/// impl finds impls for all traits its origin requires on the same type.
fn check_attached_trait_impls(impls: &[Arc<CalcitImpl>], proc_name: &str) -> Result<(), CalcitErr> {
  for (idx, imp) in impls.iter().enumerate() {
    let Some(origin) = imp.origin() else { continue };
    if impls[..idx].iter().any(|earlier| {
      earlier
        .origin()
        .is_some_and(|earlier_origin| earlier_origin.has_same_origin(origin))
    }) {
      let mut error = CalcitErr::use_str(
        CalcitErrKind::Type,
        format!(
          "{proc_name}: duplicate implementation of trait {} on the same type; a type has at most one implementation per nominal trait origin",
          origin.origin_label()
        ),
      );
      error.code = Some(String::from("E_DUPLICATE_TRAIT_IMPL"));
      return Err(error);
    }
  }
  for imp in impls {
    let Some(origin) = imp.origin() else { continue };
    let reachable = origin.normalized_reachable_traits().map_err(trait_requires_error)?;
    for required in reachable.iter().filter(|required| !required.has_same_origin(origin)) {
      let attached = impls.iter().any(|candidate| {
        candidate
          .origin()
          .is_some_and(|candidate_origin| candidate_origin.has_same_origin(required))
      });
      if !attached {
        let mut error = CalcitErr::use_str(
          CalcitErrKind::Type,
          format!(
            "{proc_name}: an impl of trait {} requires an impl of trait {} on the same type; attach one before or with it",
            origin.origin_label(),
            required.origin_label()
          ),
        );
        error.code = Some(String::from("E_IMPL_MISSING_REQUIRED_TRAIT"));
        return Err(error);
      }
    }
  }
  Ok(())
}

pub fn struct_impl_traits(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() < 2 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&struct-def:impl-traits expected 2+ arguments, but received:",
      xs,
    );
  }
  match &xs[0] {
    Calcit::StructDef(struct_def) => {
      let mut next = struct_def.as_ref().clone();
      let mut next_impls = next.impls.clone();
      next_impls.extend(collect_trait_impls(&xs[1..], "&struct-def:impl-traits")?);
      check_attached_trait_impls(&next_impls, "&struct-def:impl-traits")?;
      next.impls = next_impls;
      Ok(Calcit::StructDef(Arc::new(next)))
    }
    other => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&struct-def:impl-traits expected a struct definition, but received: {other}"),
    ),
  }
}

pub fn enum_impl_traits(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() < 2 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&enum-def:impl-traits expected 2+ arguments, but received:",
      xs,
    );
  }
  match &xs[0] {
    Calcit::EnumDef(enum_def) => {
      let mut next = enum_def.as_ref().clone();
      next.impls.extend(collect_trait_impls(&xs[1..], "&enum-def:impl-traits")?);
      check_attached_trait_impls(&next.impls, "&enum-def:impl-traits")?;
      Ok(Calcit::EnumDef(Arc::new(next)))
    }
    other => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&enum-def:impl-traits expected an enum definition, but received: {other}"),
    ),
  }
}

pub fn impl_origin(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&impl:origin expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Impl(imp) => match &imp.origin {
      Some(trait_def) => option_value::some(Calcit::Trait(trait_def.clone())),
      None => option_value::none(),
    },
    other => CalcitErr::err_str(CalcitErrKind::Type, format!("&impl:origin expected an impl, but received: {other}")),
  }
}

pub fn impl_get(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&impl:get expected 2 arguments, but received:", xs);
  }
  let name = match &xs[1] {
    Calcit::Tag(tag) => tag.ref_str(),
    Calcit::Str(s) => s.as_ref(),
    Calcit::Symbol { sym, .. } => sym.as_ref(),
    other => {
      let msg = format!(
        "&impl:get expects method name as tag/string/symbol, but received: {}",
        type_of(std::slice::from_ref(other))?.lisp_str()
      );
      return CalcitErr::err_str(CalcitErrKind::Type, msg);
    }
  };

  match &xs[0] {
    Calcit::Impl(imp) => match imp.get(name) {
      Some(value) => Ok(value.to_owned()),
      None => CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&impl:get cannot find method `{name}` in impl `{}`", imp.name),
      ),
    },
    other => CalcitErr::err_str(CalcitErrKind::Type, format!("&impl:get expected an impl, but received: {other}")),
  }
}

pub fn impl_nth(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&impl:nth expected 2 arguments, but received:", xs);
  }
  let index = match &xs[1] {
    Calcit::Number(n) if n.fract() == 0.0 && *n >= 0.0 => *n as usize,
    other => {
      let msg = format!(
        "&impl:nth expects a non-negative integer index, but received: {}",
        type_of(std::slice::from_ref(other))?.lisp_str()
      );
      return CalcitErr::err_str(CalcitErrKind::Type, msg);
    }
  };

  match &xs[0] {
    Calcit::Impl(imp) => match imp.values.get(index) {
      Some(value) => Ok(value.to_owned()),
      None => CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&impl:nth index {index} out of bounds for impl `{}`", imp.name),
      ),
    },
    other => CalcitErr::err_str(CalcitErrKind::Type, format!("&impl:nth expected an impl, but received: {other}")),
  }
}

fn parse_enum_struct(enum_struct: &CalcitStructValue, proc_name: &str) -> Result<CalcitEnumDef, CalcitErr> {
  match CalcitEnumDef::from_struct(enum_struct.to_owned()) {
    Ok(proto) => Ok(proto),
    Err(msg) => Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("{proc_name} expected a valid EnumDef, but {msg}"),
    )),
  }
}

/// Check if an enum has a variant
pub fn enum_def_has_variant(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&enum-def:has-variant? expected 2 arguments, but received:",
      xs,
    );
  }
  match (&xs[0], &xs[1]) {
    (Calcit::Struct(enum_struct), Calcit::Tag(tag)) => {
      let enum_proto = parse_enum_struct(enum_struct, "&enum-def:has-variant?")?;
      Ok(Calcit::Bool(enum_proto.find_variant(tag).is_some()))
    }
    (Calcit::EnumDef(enum_def), Calcit::Tag(tag)) => Ok(Calcit::Bool(enum_def.find_variant(tag).is_some())),
    (Calcit::Struct(_) | Calcit::EnumDef(_), other) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&enum-def:has-variant? expected a tag as second argument, but received: {other}"),
    ),
    (other, _) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&enum-def:has-variant? expected an enum as first argument, but received: {other}"),
    ),
  }
}

/// Get the arity of a variant in an enum
pub fn enum_def_variant_arity(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&enum-def:variant-arity expected 2 arguments, but received:",
      xs,
    );
  }
  match (&xs[0], &xs[1]) {
    (Calcit::Struct(enum_struct), Calcit::Tag(tag)) => {
      let enum_proto = parse_enum_struct(enum_struct, "&enum-def:variant-arity")?;
      match enum_proto.find_variant(tag) {
        Some(variant) => Ok(Calcit::Number(variant.arity() as f64)),
        None => CalcitErr::err_str(
          CalcitErrKind::Type,
          format!(
            "&enum-def:variant-arity: enum `{}` does not have variant `{}`",
            enum_proto.name(),
            tag
          ),
        ),
      }
    }
    (Calcit::EnumDef(enum_def), Calcit::Tag(tag)) => match enum_def.find_variant(tag) {
      Some(variant) => Ok(Calcit::Number(variant.arity() as f64)),
      None => CalcitErr::err_str(
        CalcitErrKind::Type,
        format!(
          "&enum-def:variant-arity: enum `{}` does not have variant `{}`",
          enum_def.name(),
          tag
        ),
      ),
    },
    (Calcit::Struct(_) | Calcit::EnumDef(_), other) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&enum-def:variant-arity expected a tag as second argument, but received: {other}"),
    ),
    (other, _) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&enum-def:variant-arity expected an enum as first argument, but received: {other}"),
    ),
  }
}

/// Validate enum tag and arity if enum metadata exists
pub fn enum_validate(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&enum:validate expected 2 arguments, but received:", xs);
  }
  match (&xs[0], &xs[1]) {
    (Calcit::Enum(enum_value), Calcit::Tag(tag)) => {
      let tuple_value = Calcit::Enum(enum_value.to_owned());
      if let Some(enum_proto) = &enum_value.sum_type {
        match enum_proto.find_variant(tag) {
          Some(variant) => {
            let expected = variant.arity();
            let actual = enum_value.extra.len();
            if expected != actual {
              return CalcitErr::err_str(
                CalcitErrKind::Type,
                format!("enum variant expects {expected} payload(s), got {actual} for {tuple_value}"),
              );
            }
          }
          None => {
            return CalcitErr::err_str(CalcitErrKind::Type, format!("enum does not have variant {tag} for {tuple_value}"));
          }
        }
      }
      Ok(Calcit::Unit)
    }
    (Calcit::Enum(_), other) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&enum:validate expected a tag as second argument, but received: {other}"),
    ),
    (other, _) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&enum:validate expected an enum value as first argument, but received: {other}"),
    ),
  }
}

pub fn invoke_method(name: &str, method_args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if method_args.is_empty() {
    return Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Arity,
      format!("invoke-method expected an operand, but received none: {method_args:?}"),
      call_stack,
    ));
  }
  let v0 = &method_args[0];
  if runner::preprocess::is_warn_dyn_method_enabled() {
    let value_type = type_of(std::slice::from_ref(v0))
      .map(|t| t.lisp_str())
      .unwrap_or_else(|_| "<unknown>".to_string());
    eprintln!(
      "[warn-dyn-method] runtime invoke-method lookup for .{name} on {value_type} {v0}",
      v0 = v0.lisp_str()
    );
  }
  use Calcit::*;
  match v0 {
    // User-defined values: multiple user candidates with the same method name are ambiguous.
    Enum(enum_value) => {
      let user_impls = enum_value.impls();
      let has_user_method = user_impls.iter().any(|imp| imp.get(name).is_some());
      if has_user_method {
        method_call_impls(user_impls, v0, name, method_args, call_stack, true)
      } else {
        let impls_value = runner::evaluate_symbol_from_program("&core-enum-impls", calcit::CORE_NS, None, call_stack)?;
        method_call(&impls_value, v0, name, method_args, call_stack)
      }
    }
    Struct(struct_value) => {
      let user_impls = &struct_value.struct_ref.impls;
      let has_user_method = user_impls.iter().any(|imp| imp.get(name).is_some());
      if has_user_method {
        method_call_impls(user_impls, v0, name, method_args, call_stack, true)
      } else {
        let impls_value = runner::evaluate_symbol_from_program("&core-struct-impls", calcit::CORE_NS, None, call_stack)?;
        method_call(&impls_value, v0, name, method_args, call_stack)
      }
    }

    // builtin values should already be preprocessed
    List(..) => {
      let impls_value = runner::evaluate_symbol_from_program("&core-list-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(&impls_value, v0, name, method_args, call_stack)
    }
    Map(..) => {
      let impls_value = runner::evaluate_symbol_from_program("&core-map-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(&impls_value, v0, name, method_args, call_stack)
    }
    Number(..) => {
      let impls_value = runner::evaluate_symbol_from_program("&core-number-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(&impls_value, v0, name, method_args, call_stack)
    }
    Str(..) => {
      let impls_value = runner::evaluate_symbol_from_program("&core-string-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(&impls_value, v0, name, method_args, call_stack)
    }
    Set(..) => {
      let impls_value = &runner::evaluate_symbol_from_program("&core-set-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(impls_value, v0, name, method_args, call_stack)
    }
    Fn { .. } | Proc(..) => {
      let impls_value = runner::evaluate_symbol_from_program("&core-fn-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(&impls_value, v0, name, method_args, call_stack)
    }
    CirruQuote(..) => {
      let impls_value = runner::evaluate_symbol_from_program("&core-cirru-quote-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(&impls_value, v0, name, method_args, call_stack)
    }
    AnyBox(..) => {
      let impls_value = runner::evaluate_symbol_from_program("&core-any-box-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(&impls_value, v0, name, method_args, call_stack)
    }
    Unit | Nil => {
      let impls_value = runner::evaluate_symbol_from_program("&core-scalar-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(&impls_value, v0, name, method_args, call_stack)
    }
    Bool(..) | Tag(..) | Symbol { .. } => {
      let impls_value = runner::evaluate_symbol_from_program("&core-text-scalar-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(&impls_value, v0, name, method_args, call_stack)
    }
    Ref(..) => {
      let impls_value = runner::evaluate_symbol_from_program("&core-ref-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(&impls_value, v0, name, method_args, call_stack)
    }
    Buffer(..) => {
      let impls_value = runner::evaluate_symbol_from_program("&core-buffer-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(&impls_value, v0, name, method_args, call_stack)
    }
    BufList(..) => {
      let impls_value = runner::evaluate_symbol_from_program("&core-buf-list-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(&impls_value, v0, name, method_args, call_stack)
    }
    StructDef(..) | EnumDef(..) | UnionDef(..) | Trait(..) | Impl(..) | Method(..) => {
      let impls_value = runner::evaluate_symbol_from_program("&core-def-impls", calcit::CORE_NS, None, call_stack)?;
      method_call(&impls_value, v0, name, method_args, call_stack)
    }
    DynTrait(dyn_trait) => invoke_dyn_trait_callable(dyn_trait, name, &method_args[1..], call_stack),
    x => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("invoke-method cannot resolve impls for value: {x}"),
      call_stack,
      x.get_location(),
    )),
  }
}

fn collect_impls_from_value(impls_value: &Calcit, call_stack: &CallStackList) -> Result<Vec<Arc<CalcitImpl>>, CalcitErr> {
  match impls_value {
    Calcit::Impl(imp) => Ok(vec![imp.to_owned()]),
    Calcit::List(list) => {
      let mut impls: Vec<Arc<CalcitImpl>> = Vec::with_capacity(list.len());
      for item in list.iter() {
        match item {
          Calcit::Impl(imp) => impls.push(imp.to_owned()),
          other => {
            return Err(CalcitErr::use_msg_stack(
              CalcitErrKind::Type,
              format!("invoke-method expects impls in list, but received: {other}"),
              call_stack,
            ));
          }
        }
      }
      Ok(impls)
    }
    other => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("invoke-method cannot resolve impls from: {other}"),
      call_stack,
      other.get_location(),
    )),
  }
}

fn method_call(
  impls_value: &Calcit,
  v0: &Calcit,
  name: &str,
  method_args: &[Calcit],
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let impls = collect_impls_from_value(impls_value, call_stack)?;
  // builtin impl lists are ordered by priority in calcit-core
  method_call_impls(&impls, v0, name, method_args, call_stack, false)
}

fn method_call_impls(
  impls: &[Arc<CalcitImpl>],
  v0: &Calcit,
  name: &str,
  method_args: &[Calcit],
  call_stack: &CallStackList,
  reject_ambiguity: bool,
) -> Result<Calcit, CalcitErr> {
  if impls.is_empty() {
    return Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Type,
      format!("invoke-method cannot resolve impls for: {v0}"),
      call_stack,
    ));
  }
  if reject_ambiguity {
    let matching: Vec<&Arc<CalcitImpl>> = impls.iter().filter(|imp| imp.get(name).is_some()).collect();
    match matching.as_slice() {
      [only] => return invoke_impl_method(only, v0, name, method_args, call_stack),
      [first, rest @ ..] => {
        let origins = matching
          .iter()
          .map(|imp| {
            imp
              .origin()
              .map(|origin| origin.origin_label())
              .unwrap_or_else(|| format!("<originless>/{}", imp.name()))
          })
          .collect::<Vec<_>>();
        let duplicate_origin = first
          .origin()
          .is_some_and(|first_origin| rest.iter().all(|c| c.origin().is_some_and(|o| o.has_same_origin(first_origin))));
        let (code, message) = if duplicate_origin {
          (
            "E_DUPLICATE_TRAIT_IMPL",
            format!(
              "ambiguous method `.{name}` has multiple implementations of the same nominal trait origin: {}; remove duplicate impl attachments",
              origins.join(", ")
            ),
          )
        } else {
          (
            "E_AMBIGUOUS_TRAIT_METHOD",
            format!(
              "ambiguous method `.{name}` has multiple nominal trait origins: {}; use `&trait-call Trait :{name} receiver ...` to select a nominal trait origin",
              origins.join(", ")
            ),
          )
        };
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          message,
          code,
          call_stack,
          v0.get_location(),
        ));
      }
      [] => {}
    }
  } else {
    for imp in impls.iter() {
      if imp.get(name).is_some() {
        return invoke_impl_method(imp, v0, name, method_args, call_stack);
      }
    }
  }
  let mut fields: Vec<String> = vec![];
  for imp in impls {
    for field in imp.fields().iter() {
      fields.push(field.to_string());
    }
  }
  let content = fields.join(" ");
  Err(CalcitErr::use_msg_stack(
    CalcitErrKind::Type,
    format!("unknown method `.{name}` for {v0}. Available methods: {content}"),
    call_stack,
  ))
}

fn invoke_method_callable(callable: &Calcit, method_args: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  match callable {
    Calcit::Fn { info, .. } => runner::run_fn(method_args, info, call_stack),
    Calcit::Proc(proc) => builtins::handle_proc(*proc, method_args, call_stack),
    Calcit::Syntax(syn, _ns) => Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Syntax,
      format!("invoke-method cannot get syntax here since instance is always evaluated, but received: {syn}"),
      call_stack,
    )),
    y => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("invoke-method expected a function to invoke, but received: {y}"),
      call_stack,
      y.get_location(),
    )),
  }
}

fn invoke_dyn_trait_callable(
  dyn_trait: &crate::calcit::CalcitDynTrait,
  method_name: &str,
  extra_args: &[Calcit],
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let key = EdnTag::new(method_name);
  let Some(callable) = dyn_trait.vtable.get(&key) else {
    let available = dyn_trait
      .vtable
      .keys()
      .map(|tag| format!(".{}", tag.ref_str()))
      .collect::<Vec<_>>()
      .join(" ");
    return Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Type,
      format!(
        "unknown method `.{method_name}` on (&dyn {}). Available methods: {available}",
        dyn_trait.trait_def.name
      ),
      call_stack,
    ));
  };
  let mut method_args = Vec::with_capacity(extra_args.len() + 1);
  method_args.push(dyn_trait.value.clone());
  method_args.extend_from_slice(extra_args);
  invoke_method_callable(callable, &method_args, call_stack)
}

/// Build the flat vtable mapping every reachable trait method to its concrete
/// implementation (or trait default) on `value`.
pub(crate) fn build_dyn_trait_vtable(
  value: &Calcit,
  trait_def: &Arc<crate::calcit::CalcitTrait>,
  call_stack: &CallStackList,
) -> Result<std::collections::HashMap<EdnTag, Calcit>, CalcitErr> {
  let reachable = trait_def.normalized_reachable_traits().map_err(trait_requires_error)?;
  let impls = collect_impls_for_value(value, false, call_stack).map_err(|err| err.with_code("E_DYN_BOX_TYPE"))?;
  let mut vtable = std::collections::HashMap::new();
  for required in reachable {
    let mut matching_impls: Vec<&Arc<CalcitImpl>> = vec![];
    for imp in iter_impls_in_precedence_order(value, &impls, false) {
      if imp.implements_trait(required.as_ref()) {
        matching_impls.push(imp);
      }
    }
    if matching_impls.len() > 1 {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "dyn:box: trait {} has {} implementations attached to receiver {}; dispatch cannot choose between duplicate impls",
          required.origin_label(),
          matching_impls.len(),
          value
        ),
        "E_DUPLICATE_TRAIT_IMPL",
        call_stack,
        value.get_location(),
      ));
    }
    let Some(selected_impl) = matching_impls.first() else {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!("dyn:box: {value} does not implement trait {}", required.origin_label()),
        "E_DYN_BOX_TYPE",
        call_stack,
        value.get_location(),
      ));
    };
    for (method, kind) in required.methods.iter().zip(required.member_kinds.iter()) {
      if *kind == crate::calcit::CalcitTraitMemberKind::Field {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "dyn:box: trait {} has `:field` member `{}` and is not object-safe",
            required.origin_label(),
            method.ref_str()
          ),
          "E_TRAIT_NOT_OBJECT_SAFE",
          call_stack,
          value.get_location(),
        ));
      }
      let callable = if let Some(entry) = selected_impl.get(method.ref_str()) {
        entry.clone()
      } else if let Some(default_fn) = required.get_default(method.ref_str()) {
        Calcit::Fn {
          id: Arc::from(format!("default:{}:{}", required.name.ref_str(), method.ref_str())),
          info: default_fn.clone(),
        }
      } else {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "dyn:box: impl {} for trait {} is missing method `.{}`",
            selected_impl.name(),
            required.origin_label(),
            method.ref_str()
          ),
          "E_DYN_BOX_TYPE",
          call_stack,
          value.get_location(),
        ));
      };
      vtable.insert(method.clone(), callable);
    }
  }
  Ok(vtable)
}

fn invoke_impl_method(
  impl_value: &CalcitImpl,
  v0: &Calcit,
  name: &str,
  method_args: &[Calcit],
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  match impl_value.get(name) {
    Some(v) => invoke_method_callable(v, method_args, call_stack),
    None => {
      let content = impl_value.fields().iter().map(|x| x.to_string()).collect::<Vec<_>>().join(" ");
      Err(CalcitErr::use_msg_stack(
        CalcitErrKind::Type,
        format!("unknown method `.{name}` for {v0}. Available methods: {content}"),
        call_stack,
      ))
    }
  }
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

pub fn enum_nth(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&enum:nth expected 2 arguments, but received:", xs);
  }
  match (&xs[0], &xs[1]) {
    (Calcit::Enum(CalcitEnumValue { tag, extra, .. }), Calcit::Number(n)) => match f64_to_usize(*n) {
      Ok(0) => Ok((**tag).to_owned()) as Result<Calcit, CalcitErr>,
      Ok(m) => {
        if m - 1 < extra.len() {
          Ok(extra[m - 1].to_owned())
        } else {
          let size = extra.len() + 1;
          CalcitErr::err_str(
            CalcitErrKind::Arity,
            format!("&enum:nth index out of range. Enum has {size} elements, but trying to index with {m}"),
          )
        }
      }
      Err(e) => CalcitErr::err_str(CalcitErrKind::Type, format!("&enum:nth expected a valid index, {e}")),
    },
    (a, b) => {
      let msg = format!(
        "&enum:nth requires an enum value and an index, but received: {} and {}",
        type_of(std::slice::from_ref(a))?.lisp_str(),
        type_of(std::slice::from_ref(b))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeEnumNth).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn assoc(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 3 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&enum:assoc expected 3 arguments, but received:", xs);
  }
  match (&xs[0], &xs[1]) {
    (Calcit::Enum(CalcitEnumValue { tag, extra, sum_type }), Calcit::Number(n)) => match f64_to_usize(*n) {
      Ok(idx) => {
        if idx == 0 {
          Ok(Calcit::Enum(CalcitEnumValue {
            tag: Arc::new(xs[2].to_owned()),
            extra: extra.to_owned(),
            sum_type: sum_type.to_owned(),
          }))
        } else if idx - 1 < extra.len() {
          let mut new_extra = extra.as_ref().to_owned();
          xs[2].clone_into(&mut new_extra[idx - 1]);
          Ok(Calcit::Enum(CalcitEnumValue::new(tag.to_owned(), new_extra, sum_type.to_owned())))
        } else {
          CalcitErr::err_str(
            CalcitErrKind::Arity,
            format!("&enum:assoc index out of range. Tuple only has fields at index 0, 1, but received unknown index: {idx}"),
          )
        }
      }
      Err(e) => CalcitErr::err_str(CalcitErrKind::Type, e),
    },
    (a, b, ..) => {
      let msg = format!(
        "&enum:assoc requires an enum value and an index, but received: {} and {}",
        type_of(std::slice::from_ref(a))?.lisp_str(),
        type_of(std::slice::from_ref(b))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeEnumAssoc).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn enum_count(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&enum:count expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Enum(CalcitEnumValue { extra, .. }) => Ok(Calcit::Number((extra.len() + 1) as f64)),
    x => {
      let msg = format!(
        "&enum:count requires an enum value, but received: {}",
        type_of(std::slice::from_ref(x))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeEnumCount).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn enum_impls(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&enum:impls expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Enum(enum_value) => Ok(Calcit::from(
      enum_value.impls().iter().cloned().map(Calcit::Impl).collect::<Vec<_>>(),
    )),
    x => {
      let msg = format!(
        "&enum:impls requires an enum value, but received: {}",
        type_of(std::slice::from_ref(x))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeEnumImpls).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn enum_params(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&enum:params expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Enum(CalcitEnumValue { extra, .. }) => {
      // Ok(Calcit::List(extra.iter().map(|x| Arc::new(x.to_owned())).collect_into(vec![])))
      let mut ys = vec![];
      for x in extra.iter() {
        ys.push(x.to_owned());
      }
      Ok(Calcit::from(ys))
    }
    x => {
      let msg = format!(
        "&enum:params requires an enum value, but received: {}",
        type_of(std::slice::from_ref(x))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeEnumParams).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

fn collect_optional_core_impls(name: &str, call_stack: &CallStackList) -> Result<Vec<Arc<CalcitImpl>>, CalcitErr> {
  match runner::evaluate_symbol_from_program(name, calcit::CORE_NS, None, call_stack) {
    Ok(value) => collect_impls_from_value(&value, call_stack),
    // Unit tests and embedding users can construct a named value before the
    // core program is loaded. Attached impls must remain usable in that state.
    Err(err) if err.kind == CalcitErrKind::Var => Ok(vec![]),
    Err(err) => Err(err),
  }
}

fn collect_impls_for_value(
  value: &Calcit,
  include_def_instance_impls: bool,
  call_stack: &CallStackList,
) -> Result<Vec<Arc<CalcitImpl>>, CalcitErr> {
  match value {
    Calcit::Enum(enum_value) => {
      let mut impls = collect_optional_core_impls("&core-enum-impls", call_stack)?;
      impls.extend(enum_value.impls().iter().cloned());
      Ok(impls)
    }
    Calcit::Struct(struct_value) => {
      let mut impls = collect_optional_core_impls("&core-struct-impls", call_stack)?;
      impls.extend(struct_value.struct_ref.impls.iter().cloned());
      Ok(impls)
    }
    // Introspection tools like `&methods-of` inspect what methods instances of a
    // bare definition carry, whereas trait dispatch and `assert-traits` check
    // the definition value itself (`&core-def-impls`).
    Calcit::StructDef(struct_def) if include_def_instance_impls => {
      let mut impls = collect_optional_core_impls("&core-struct-impls", call_stack)?;
      impls.extend(struct_def.impls.iter().cloned());
      Ok(impls)
    }
    Calcit::EnumDef(enum_def) if include_def_instance_impls => {
      let mut impls = collect_optional_core_impls("&core-enum-impls", call_stack)?;
      impls.extend(enum_def.impls().iter().cloned());
      Ok(impls)
    }
    Calcit::List(..) => collect_optional_core_impls("&core-list-impls", call_stack),
    Calcit::Map(..) => collect_optional_core_impls("&core-map-impls", call_stack),
    Calcit::Number(..) => collect_optional_core_impls("&core-number-impls", call_stack),
    Calcit::Str(..) => collect_optional_core_impls("&core-string-impls", call_stack),
    Calcit::Set(..) => collect_optional_core_impls("&core-set-impls", call_stack),
    Calcit::Fn { .. } | Calcit::Proc(..) => collect_optional_core_impls("&core-fn-impls", call_stack),
    Calcit::Bool(..) | Calcit::Tag(..) | Calcit::Symbol { .. } => collect_optional_core_impls("&core-text-scalar-impls", call_stack),
    Calcit::CirruQuote(..) => collect_optional_core_impls("&core-cirru-quote-impls", call_stack),
    Calcit::AnyBox(..) => collect_optional_core_impls("&core-any-box-impls", call_stack),
    Calcit::Unit | Calcit::Nil => collect_optional_core_impls("&core-scalar-impls", call_stack),
    Calcit::Ref(..) => collect_optional_core_impls("&core-ref-impls", call_stack),
    Calcit::Buffer(..) => collect_optional_core_impls("&core-buffer-impls", call_stack),
    Calcit::BufList(..) => collect_optional_core_impls("&core-buf-list-impls", call_stack),
    Calcit::StructDef(..) | Calcit::EnumDef(..) | Calcit::UnionDef(..) | Calcit::Trait(..) | Calcit::Impl(..) | Calcit::Method(..) => {
      collect_optional_core_impls("&core-def-impls", call_stack)
    }
    other => Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("&assert-traits cannot resolve impls for: {other}"),
      call_stack,
      other.get_location(),
    )),
  }
}

fn iter_impls_in_precedence_order<'a>(
  value: &'a Calcit,
  impls: &'a [Arc<CalcitImpl>],
  include_def_instance_impls: bool,
) -> Box<dyn Iterator<Item = &'a Arc<CalcitImpl>> + 'a> {
  match value {
    // user values are last-wins, so higher precedence is later entries.
    // Bare struct/enum definitions attach instance impls the same way when
    // introspected, whereas definition values themselves use `&core-def-impls`
    // in core first-wins order.
    Calcit::Enum(..) | Calcit::Struct(..) => Box::new(impls.iter().rev()),
    Calcit::StructDef(..) | Calcit::EnumDef(..) if include_def_instance_impls => Box::new(impls.iter().rev()),
    // builtin core impl lists are first-wins and order-sensitive
    _ => Box::new(impls.iter()),
  }
}

fn trait_method_names(trait_def: &CalcitTrait) -> String {
  trait_def
    .methods
    .iter()
    .map(|x| format!(":{}", x.ref_str()))
    .collect::<Vec<_>>()
    .join(" ")
}

/// Explicit trait method call that bypasses `.method` dispatch.
/// Usage: (&trait-call Trait :method receiver & args)
///
/// Notes:
/// - It selects the impl struct by matching `impl.origin` with the target trait.
/// - Multiple impls of the selected origin are rejected in every type mode.
pub fn trait_call(xs: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if xs.len() < 3 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&trait-call expected 3+ arguments (trait, method, receiver, & args), but received:",
      xs,
    );
  }

  let trait_def = match &xs[0] {
    Calcit::Trait(trait_def) => trait_def.to_owned(),
    other => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&trait-call expected a trait definition as first argument, but received: {other}"),
      );
    }
  };

  let method_name = match &xs[1] {
    Calcit::Tag(tag) => tag.ref_str().to_string(),
    Calcit::Symbol { sym, .. } => sym.as_ref().to_string(),
    Calcit::Str(s) => s.as_ref().to_string(),
    other => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&trait-call expected method name as tag/symbol/string, but received: {other}"),
      );
    }
  };

  if !trait_def.has_method(&method_name) {
    return Err(CalcitErr::use_msg_stack(
      CalcitErrKind::Type,
      format!(
        "&trait-call: trait {} does not define method :{}. Available methods: {}",
        trait_def.name,
        method_name,
        trait_method_names(&trait_def)
      ),
      call_stack,
    ));
  }

  let receiver = &xs[2];
  if let Calcit::DynTrait(dyn_trait) = receiver {
    let reachable = dyn_trait.trait_def.normalized_reachable_traits().map_err(trait_requires_error)?;
    if !reachable.iter().any(|candidate| candidate.has_same_origin(&trait_def)) {
      return Err(CalcitErr::use_msg_stack(
        CalcitErrKind::Type,
        format!(
          "&trait-call: (&dyn {}) does not provide trait {}",
          dyn_trait.trait_def.name,
          trait_def.origin_label()
        ),
        call_stack,
      ));
    }
    return invoke_dyn_trait_callable(dyn_trait, &method_name, &xs[3..], call_stack);
  }
  let attached_impls: Option<&[Arc<CalcitImpl>]> = match receiver {
    Calcit::Enum(enum_value) => Some(enum_value.impls()),
    Calcit::Struct(struct_value) => Some(&struct_value.struct_ref.impls),
    _ => None,
  };
  let mut matching_impls: Vec<Arc<CalcitImpl>> = vec![];
  if let Some(attached) = attached_impls {
    for imp in attached {
      if imp.implements_trait(&trait_def) {
        matching_impls.push(imp.clone());
      }
    }
  }
  if matching_impls.is_empty() {
    let impls = collect_impls_for_value(receiver, false, call_stack)?;
    for imp in iter_impls_in_precedence_order(receiver, &impls, false) {
      if imp.implements_trait(&trait_def) {
        matching_impls.push(imp.clone());
      }
    }
  }

  if matching_impls.len() > 1 {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "&trait-call: trait {} has {} implementations attached to the same receiver; dispatch cannot choose between duplicate impls",
        trait_def.origin_label(),
        matching_impls.len()
      ),
      "E_DUPLICATE_TRAIT_IMPL",
      call_stack,
      receiver.get_location(),
    ));
  }

  let mut method_args: Vec<Calcit> = Vec::with_capacity(xs.len().saturating_sub(2));
  method_args.push(receiver.to_owned());
  method_args.extend_from_slice(&xs[3..]);

  if let Some(impl_value) = matching_impls.first() {
    return invoke_impl_method(impl_value.as_ref(), receiver, &method_name, &method_args, call_stack);
  }

  // Direct plain-Struct `update` / `assoc` are statically checked via field-dependent
  // `checked_call_contract.rs` without giving plain Struct a generic `Updatable`
  // or `Associable` impl; dispatch to `&core-struct-methods` when no custom
  // trait impl is attached.
  if matches!(receiver, Calcit::Struct(_))
    && ((method_name == "update" && trait_def.definition_ref.as_deref() == Some("calcit.core/Updatable"))
      || (method_name == "assoc" && trait_def.definition_ref.as_deref() == Some("calcit.core/Associable")))
  {
    let impls = collect_impls_for_value(receiver, false, call_stack)?;
    if let Some(struct_methods) = impls.iter().find(|imp| imp.name().ref_str() == "&core-struct-methods") {
      return invoke_impl_method(struct_methods.as_ref(), receiver, &method_name, &method_args, call_stack);
    }
  }

  if let Some(default_impl) = trait_def.get_default(&method_name) {
    return runner::run_fn(&method_args, default_impl, call_stack);
  }

  Err(CalcitErr::use_msg_stack_location(
    CalcitErrKind::Type,
    format!(
      "&trait-call: cannot find impl for trait {} on {receiver}. Hint: use `defimpl` to create impls tagged by trait.",
      trait_def.origin_label()
    ),
    call_stack,
    receiver.get_location(),
  ))
}

/// Method names declared directly on a bare trait definition (with leading dot).
/// Traits declare methods directly rather than through attached impls, so this
/// is handled separately from `collect_impls_for_value`.
pub fn assert_traits(xs: &[Calcit], call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&assert-traits expected 2 arguments, but received:", xs);
  }

  let value = &xs[0];
  let trait_def = match &xs[1] {
    Calcit::Trait(trait_def) => trait_def.to_owned(),
    other => {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("&assert-traits expected a trait definition, but received: {other}"),
      );
    }
  };

  if let Calcit::DynTrait(dyn_trait) = value {
    let reachable = dyn_trait.trait_def.normalized_reachable_traits().map_err(trait_requires_error)?;
    if reachable.iter().any(|candidate| candidate.has_same_origin(&trait_def)) {
      return Ok(value.to_owned());
    }
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!(
        "assert-traits failed: {value} does not satisfy required trait {}",
        trait_def.origin_label()
      ),
      call_stack,
      value.get_location(),
    ));
  }

  let impls = collect_impls_for_value(value, false, call_stack)?;
  let selected_impl = iter_impls_in_precedence_order(value, &impls, false).find(|imp| imp.implements_trait(&trait_def));

  let Some(selected_impl) = selected_impl else {
    let available = impls
      .iter()
      .filter_map(|imp| imp.trait_name())
      .map(ToString::to_string)
      .collect::<Vec<_>>()
      .join(" ");
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!(
        "assert-traits failed: {value} does not nominally implement {trait_def}. Available trait impls: {}",
        if available.is_empty() { "(none)" } else { &available }
      ),
      call_stack,
      value.get_location(),
    ));
  };

  let missing = trait_def
    .methods
    .iter()
    .filter(|method| selected_impl.get(method.ref_str()).is_none())
    .map(ToString::to_string)
    .collect::<Vec<_>>();
  if !missing.is_empty() {
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!(
        "assert-traits failed: impl {} for trait {} is incomplete. Missing: {}",
        selected_impl.name(),
        trait_def.name,
        missing.join(" ")
      ),
      call_stack,
      value.get_location(),
    ));
  }

  // A child trait holds only when every required trait is also implemented.
  let reachable = trait_def.normalized_reachable_traits().map_err(trait_requires_error)?;
  if let Some(required) = reachable
    .iter()
    .filter(|required| !required.has_same_origin(&trait_def))
    .find(|required| !impls.iter().any(|imp| imp.implements_trait(required)))
  {
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!(
        "assert-traits failed: {value} implements {} but not its required trait {}",
        trait_def.name, required.name
      ),
      call_stack,
      value.get_location(),
    ));
  }

  Ok(value.to_owned())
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

pub fn buffer(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let mut buf: Vec<u8> = Vec::with_capacity(xs.len());
  for x in xs {
    match x {
      Calcit::Number(n) => {
        let n = n.round() as u8;
        buf.push(n);
      }
      Calcit::Str(y) => {
        if y.len() == 2 {
          match hex::decode(&**y) {
            Ok(b) => {
              if b.len() == 1 {
                buf.push(b[0])
              } else {
                return CalcitErr::err_str(
                  CalcitErrKind::Type,
                  format!("&buffer hex for buffer might be too large, but received: {b:?}"),
                );
              }
            }
            Err(e) => {
              return CalcitErr::err_str(
                CalcitErrKind::Type,
                format!("&buffer expected a length 2 hex string, but received: {y} {e}"),
              );
            }
          }
        } else {
          return CalcitErr::err_str(
            CalcitErrKind::Type,
            format!("&buffer expected a length 2 hex string, but received: {y}"),
          );
        }
      }
      _ => return CalcitErr::err_str(CalcitErrKind::Type, format!("&buffer expected a hex string, but received: {x}")),
    }
  }
  Ok(Calcit::Buffer(buf.into()))
}

/// Return the byte length of an immutable Buffer.
pub fn buffer_count(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Arity,
      format!("&buffer:count expected 1 argument, got {}", xs.len()),
    ));
  }
  let [Calcit::Buffer(bytes)] = xs else {
    let msg = format!(
      "&buffer:count expected a Buffer, but received: {}",
      type_of(std::slice::from_ref(&xs[0]))?.lisp_str(),
    );
    return Err(CalcitErr::use_str(CalcitErrKind::Type, msg));
  };
  Ok(Calcit::Number(bytes.len() as f64))
}

/// Encode a String as UTF-8 bytes into an immutable Buffer.
pub fn buffer_from_utf8(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Arity,
      format!("&buffer:from-utf8 expected 1 argument, got {}", xs.len()),
    ));
  }
  let [Calcit::Str(s)] = xs else {
    let msg = format!(
      "&buffer:from-utf8 expected a String, but received: {}",
      type_of(std::slice::from_ref(&xs[0]))?.lisp_str(),
    );
    return Err(CalcitErr::use_str(CalcitErrKind::Type, msg));
  };
  Ok(Calcit::Buffer(s.as_bytes().to_vec().into()))
}

/// Decode a Buffer as strict UTF-8 text and preserve invalid sequences as Result :err.
pub fn buffer_to_utf8(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Arity,
      format!("&buffer:to-utf8 expected 2 arguments, got {}", xs.len()),
    ));
  }
  let [result_type @ Calcit::EnumDef(_), Calcit::Buffer(bytes)] = xs else {
    let msg = format!(
      "&buffer:to-utf8 expected the Result enum definition and a buffer, but received: {} and {}",
      type_of(std::slice::from_ref(&xs[0]))?.lisp_str(),
      type_of(std::slice::from_ref(&xs[1]))?.lisp_str(),
    );
    return Err(CalcitErr::use_str(CalcitErrKind::Type, msg));
  };
  let parsed = std::str::from_utf8(bytes)
    .map(Calcit::new_str)
    .map_err(|error| format!("invalid UTF-8 bytes: {error}"));
  result_from_parse(result_type, parsed)
}

pub fn hash(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&hash expected 1 argument, but received:", xs);
  }

  let mut s = DefaultHasher::new();
  xs[0].hash(&mut s);
  Ok(Calcit::Number(s.finish() as f64))
}

/// extract out calcit internal meta code
pub fn extract_code_into_edn(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&extract-code-into-edn expected 1 argument, but received:",
      xs,
    );
  }
  if let Some(kind) = find_value_outside_code(&xs[0]) {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&extract-code-into-edn cannot represent a {kind} value as code"),
    );
  }
  Ok(edn_to_calcit(&dump_code(&xs[0]), &Calcit::Nil))
}

/// Runtime-only values that have no code representation, searched through data containers.
fn find_value_outside_code(code: &Calcit) -> Option<&'static str> {
  match code {
    Calcit::Ref(..) => Some("ref"),
    Calcit::Buffer(_) => Some("buffer"),
    Calcit::BufList(_) => Some("buf-list"),
    Calcit::Recur(_) => Some("recur"),
    Calcit::Trait(_) => Some("trait"),
    Calcit::AnyBox(_) => Some("any-box"),
    Calcit::DynTrait(_) => Some("dyn-trait"),
    Calcit::Thunk(thunk) => find_value_outside_code(thunk.get_code()),
    Calcit::List(xs) => xs.iter().find_map(find_value_outside_code),
    Calcit::Set(xs) => xs.iter().find_map(find_value_outside_code),
    Calcit::Map(xs) => xs
      .iter()
      .find_map(|(k, v)| find_value_outside_code(k).or_else(|| find_value_outside_code(v))),
    Calcit::Enum(value) => value.extra.iter().find_map(find_value_outside_code),
    Calcit::Struct(value) => value.values.iter().find_map(find_value_outside_code),
    _ => None,
  }
}

/// turns data back into code in generating js
pub fn data_to_code(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&data-to-code expected 1 argument, but received:", xs);
  }

  match data_to_calcit(&xs[0], GEN_NS, GENERATED_DEF) {
    Ok(v) => Ok(v),
    Err(e) => CalcitErr::err_str(CalcitErrKind::Syntax, format!("&data-to-code failed: {e}")),
  }
}

/// util function to read CirruQuote, only used in list
pub fn cirru_nth(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&cirru-nth expected 2 arguments, but received:", xs);
  }
  match (&xs[0], &xs[1]) {
    (Calcit::CirruQuote(code), Calcit::Number(n)) => match f64_to_usize(*n) {
      Ok(idx) => match code {
        Cirru::List(xs) => match xs.get(idx) {
          Some(v) => Ok(Calcit::CirruQuote(v.to_owned())),
          None => CalcitErr::err_str(CalcitErrKind::Arity, format!("&cirru-nth index out of range: {idx}")),
        },
        Cirru::Leaf(xs) => CalcitErr::err_str(CalcitErrKind::Type, format!("&cirru-nth does not work on leaf: {xs}")),
      },
      Err(e) => CalcitErr::err_str(CalcitErrKind::Type, format!("&cirru-nth expected a valid index, {e}")),
    },
    (Calcit::CirruQuote(_c), x) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&cirru-nth expected a number for index, but received: {x}"),
    ),
    (x, _y) => CalcitErr::err_str(CalcitErrKind::Type, format!("&cirru-nth expected a Cirru quote, but received: {x}")),
  }
}

pub fn cirru_type(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&cirru-type expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::CirruQuote(code) => match code {
      Cirru::List(_) => Ok(Calcit::Tag("list".into())),
      Cirru::Leaf(_) => Ok(Calcit::Tag("leaf".into())),
    },
    a => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&cirru-type expected a Cirru quote, but received: {a}"),
    ),
  }
}

pub fn list_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "list? expected 1 argument, but received:", xs);
  }
  Ok(Calcit::Bool(matches!(&xs[0], Calcit::List(_))))
}

pub fn tag_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "tag? expected 1 argument, but received:", xs);
  }
  Ok(Calcit::Bool(matches!(&xs[0], Calcit::Tag(_))))
}

pub fn symbol_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "symbol? expected 1 argument, but received:", xs);
  }
  Ok(Calcit::Bool(matches!(&xs[0], Calcit::Symbol { .. })))
}

pub fn nil_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "nil? expected 1 argument, but received:", xs);
  }
  Ok(Calcit::Bool(matches!(&xs[0], Calcit::Nil)))
}

pub fn string_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "string? expected 1 argument, but received:", xs);
  }
  Ok(Calcit::Bool(matches!(&xs[0], Calcit::Str(_))))
}

pub fn map_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "map? expected 1 argument, but received:", xs);
  }
  Ok(Calcit::Bool(matches!(&xs[0], Calcit::Map(_))))
}

pub fn number_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "number? expected 1 argument, but received:", xs);
  }
  Ok(Calcit::Bool(matches!(&xs[0], Calcit::Number(_))))
}

pub fn bool_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "bool? expected 1 argument, but received:", xs);
  }
  Ok(Calcit::Bool(matches!(&xs[0], Calcit::Bool(_))))
}

pub fn set_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "set? expected 1 argument, but received:", xs);
  }
  Ok(Calcit::Bool(matches!(&xs[0], Calcit::Set(_))))
}

pub fn enum_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "enum? expected 1 argument, but received:", xs);
  }
  if matches!(&xs[0], Calcit::EnumDef(_)) {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      "`enum?` now checks enum values; use `enum-def?` for a value produced by `defenum`",
    );
  }
  Ok(Calcit::Bool(matches!(&xs[0], Calcit::Enum { .. })))
}

pub fn struct_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "struct? expected 1 argument, but received:", xs);
  }
  if matches!(&xs[0], Calcit::StructDef(_)) {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      "`struct?` now checks struct values; use `struct-def?` for a value produced by `defstruct`",
    );
  }
  Ok(Calcit::Bool(matches!(&xs[0], Calcit::Struct { .. })))
}

pub fn fn_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "fn? expected 1 argument, but received:", xs);
  }
  Ok(Calcit::Bool(matches!(&xs[0], Calcit::Fn { .. } | Calcit::Proc(_))))
}

pub fn is_spreading_mark(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "is-spreading-mark? expected 1 argument, but received:", xs);
  }
  match &xs[0] {
    Calcit::Syntax(CalcitSyntax::ArgSpread, _) => Ok(Calcit::Bool(true)),
    _ => Ok(Calcit::Bool(false)),
  }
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

/// `with-type-slot` runtime stub: type binding is handled entirely at preprocess time.
/// Reaching it at runtime indicates a compiler preprocessing bug.
pub fn with_type_slot_runtime(_xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  CalcitErr::err_str(
    CalcitErrKind::Unexpected,
    "internal compiler error: with-type-slot escaped preprocessing",
  )
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::CalcitStructDef;

  #[test]
  fn implicit_self_generic_is_added_to_trait_fn_schemas() {
    let sym = |name: &str| Calcit::Symbol {
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("app.main"),
        at_def: Arc::from("T"),
      }),
      location: None,
    };
    let arrow = |ret: Calcit| Calcit::from(vec![sym("->"), ret]);
    let compact = Calcit::from(vec![sym("Fn"), sym("Self"), arrow(sym("Self"))]);
    assert_eq!(
      with_implicit_self_generic(&compact).to_string(),
      Calcit::from(vec![
        sym("Fn"),
        sym("Self"),
        arrow(sym("Self")),
        Calcit::from(vec![Calcit::tag("generics"), sym("Self")])
      ])
      .to_string()
    );
    let with_clause = Calcit::from(vec![
      sym("Fn"),
      sym("Self"),
      sym("K"),
      arrow(sym("Bool")),
      Calcit::from(vec![Calcit::tag("generics"), sym("K")]),
    ]);
    let generics_clause = Calcit::from(vec![Calcit::tag("generics"), sym("Self"), sym("K")]).to_string();
    assert!(with_implicit_self_generic(&with_clause).to_string().contains(&generics_clause));
    let declared = Calcit::from(vec![
      sym("Fn"),
      sym("Self"),
      arrow(sym("Self")),
      Calcit::from(vec![Calcit::tag("generics"), sym("Self")]),
    ]);
    assert_eq!(with_implicit_self_generic(&declared).to_string(), declared.to_string());
    let no_self = Calcit::from(vec![sym("Fn"), sym("T"), arrow(sym("T"))]);
    assert_eq!(with_implicit_self_generic(&no_self).to_string(), no_self.to_string());

    for generics_key in [Calcit::new_str("generics"), sym("generics")] {
      let schema_map = Calcit::from(vec![
        sym("{}"),
        Calcit::from(vec![Calcit::tag("args"), Calcit::from(vec![sym("[]"), sym("'Self"), sym("'T")])]),
        Calcit::from(vec![Calcit::tag("return"), sym("'Self")]),
        Calcit::from(vec![generics_key, Calcit::from(vec![sym("[]"), sym("'T")])]),
      ]);
      let rewritten = with_implicit_self_generic(&schema_map);
      let parsed = CalcitTypeAnnotation::extract_fn_annotation_from_hint_form(&Calcit::from(vec![sym("hint-fn"), rewritten]))
        .expect("rewritten schema map should parse");
      let CalcitTypeAnnotation::Fn(signature) = parsed.as_ref() else {
        panic!("expected Fn annotation, got {parsed:?}");
      };
      assert_eq!(signature.generics.as_slice(), &[Arc::<str>::from("Self"), Arc::<str>::from("T")]);
    }

    for head in ["fn", "core/fn", "calcit.core/fn"] {
      let method = Calcit::from(vec![
        sym(head),
        Calcit::from(vec![sym("self")]),
        Calcit::from(vec![sym("hint-fn"), compact.clone()]),
        sym("self"),
      ]);
      assert!(
        with_implicit_self_generic_in_method_hint(&method)
          .to_string()
          .contains(&Calcit::from(vec![Calcit::tag("generics"), sym("Self")]).to_string()),
        "expected implicit Self generic for `{head}`"
      );
    }
    let unrelated = Calcit::from(vec![
      sym("other/fn"),
      Calcit::from(vec![sym("self")]),
      Calcit::from(vec![sym("hint-fn"), compact]),
      sym("self"),
    ]);
    assert_eq!(
      with_implicit_self_generic_in_method_hint(&unrelated).to_string(),
      unrelated.to_string()
    );
  }
  use crate::calcit::{
    CalcitFn, CalcitFnArgs, CalcitFnCallShape, CalcitFnUsageMeta, CalcitGenericBound, CalcitLocal, CalcitScope, CalcitSymbolInfo,
  };

  #[test]
  fn trait_member_types_qualify_only_outside_callable_schema_heads() {
    let _guard = program::lock_program_test_state();
    let ns = "test.meta.trait-member-qualify";
    let entry = || program::ProgramDefEntry {
      code: Calcit::Nil,
      schema: crate::calcit::DYNAMIC_TYPE.clone(),
      doc: Arc::from(""),
      examples: vec![],
      ffi: None,
      tags: Default::default(),
    };
    program::install_internal_source_namespace(
      Arc::from(ns),
      program::ProgramFileData {
        import_map: HashMap::new(),
        defs: HashMap::from([(Arc::from("Box"), entry()), (Arc::from("Style"), entry())]),
      },
    )
    .expect("install namespace");
    let sym = |name: &str| Calcit::Symbol {
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from(ns),
        at_def: Arc::from("Host"),
      }),
      location: None,
    };
    let quote = |item: Calcit| Calcit::from(vec![Calcit::Syntax(CalcitSyntax::Quote, Arc::from(ns)), item]);
    let qualify = |form: Calcit| qualify_trait_member_type_form(&form, ns).to_string();

    let leaf = qualify(quote(sym("Style")));
    let fn_argument = qualify(quote(Calcit::from(vec![sym("Box"), sym("Fn")])));
    let macro_argument = qualify(Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeEnum),
      quote(sym("Box")),
      quote(sym("Macro")),
    ]));
    let compact_schema = qualify(quote(Calcit::from(vec![sym("Fn"), sym("Style")])));
    let canonical_schema = qualify(Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeEnum),
      quote(sym("Fn")),
      quote(sym("Style")),
    ]));
    let missing = qualify(quote(sym("Missing")));
    program::remove_internal_source_namespace(ns);

    assert!(leaf.contains("test.meta.trait-member-qualify/Style"), "{leaf}");
    assert!(fn_argument.contains("test.meta.trait-member-qualify/Box"), "{fn_argument}");
    assert!(macro_argument.contains("test.meta.trait-member-qualify/Box"), "{macro_argument}");
    assert!(!compact_schema.contains("trait-member-qualify/"), "{compact_schema}");
    assert!(!canonical_schema.contains("trait-member-qualify/"), "{canonical_schema}");
    assert!(!missing.contains("trait-member-qualify/"), "{missing}");
  }

  fn symbol(name: &str) -> Calcit {
    Calcit::Symbol {
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("test.meta"),
        at_def: Arc::from("enum-where-tests"),
      }),
      location: None,
    }
  }

  fn shown_maybe_enum(show_trait: Arc<CalcitTrait>) -> CalcitEnumDef {
    CalcitEnumDef::from_struct(CalcitStructValue {
      struct_ref: Arc::new(CalcitStructDef {
        field_defaults: Default::default(),
        definition_ref: None,
        name: EdnTag::new("ShownMaybe"),
        fields: Arc::new(vec![EdnTag::new("none"), EdnTag::new("some")]),
        declaration_fields: None,
        field_types: Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone(); 2]),
        generics: Arc::new(vec![Arc::from("T")]),
        where_bounds: Arc::new(vec![CalcitGenericBound {
          name: Arc::from("T"),
          traits: Arc::new(vec![show_trait]),
        }]),
        impls: vec![],
      }),
      values: Arc::from([
        Calcit::List(Arc::new(CalcitList::Vector(vec![]))),
        Calcit::List(Arc::new(CalcitList::Vector(vec![symbol("T")]))),
      ]),
    })
    .expect("valid enum")
  }

  fn value_with_trait(trait_def: Arc<CalcitTrait>) -> Calcit {
    let mut struct_def = CalcitStructDef::from_fields(EdnTag::new("ShownValue"), vec![]);
    struct_def.impls.push(Arc::new(CalcitImpl {
      name: trait_def.name.clone(),
      origin: Some(trait_def),
      fields: Arc::new(vec![]),
      values: Arc::new(vec![]),
      associated_types: Arc::new(vec![]),
    }));
    Calcit::Struct(CalcitStructValue {
      struct_ref: Arc::new(struct_def),
      values: crate::calcit::empty_struct_values(),
    })
  }

  fn constant_method(value: &str) -> Calcit {
    Calcit::Fn {
      id: crate::calcit::gen_core_id(),
      info: Arc::new(CalcitFn {
        name: Arc::from("render"),
        def_ns: Arc::from("test.meta"),
        def_ref: None,
        usage: CalcitFnUsageMeta::default(),
        scope: Arc::new(CalcitScope::default()),
        args: Arc::new(CalcitFnArgs::Args(vec![CalcitLocal::track_sym(&Arc::from("self"))])),
        call_shape: CalcitFnCallShape::fixed(1),
        body: vec![Calcit::Str(Arc::from(value))],
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![crate::calcit::DYNAMIC_TYPE.clone()],
        return_type: Arc::new(CalcitTypeAnnotation::String),
        rest_type: None,
      }),
    }
  }

  #[test]
  fn explicit_trait_call_selects_exact_nominal_origin() {
    // Trait lookup can lazily compile core impls loaded by another test.
    let _guard = crate::program::lock_program_test_state();
    let left = Arc::new(
      CalcitTrait::new_runtime(
        EdnTag::new("Show"),
        vec![EdnTag::new("render")],
        vec![Arc::new(CalcitTypeAnnotation::DynFn)],
      )
      .with_definition_ref("app.a", "Show"),
    );
    let right = Arc::new(
      CalcitTrait::new_runtime(
        EdnTag::new("Show"),
        vec![EdnTag::new("render")],
        vec![Arc::new(CalcitTypeAnnotation::DynFn)],
      )
      .with_definition_ref("app.b", "Show"),
    );
    let mut receiver_def = CalcitStructDef::from_fields(EdnTag::new("Card"), vec![]);
    receiver_def.impls = vec![
      Arc::new(CalcitImpl {
        name: EdnTag::new("LeftShow"),
        origin: Some(left.clone()),
        fields: Arc::new(vec![EdnTag::new("render")]),
        values: Arc::new(vec![constant_method("A")]),
        associated_types: Arc::new(vec![]),
      }),
      Arc::new(CalcitImpl {
        name: EdnTag::new("RightShow"),
        origin: Some(right.clone()),
        fields: Arc::new(vec![EdnTag::new("render")]),
        values: Arc::new(vec![constant_method("B")]),
        associated_types: Arc::new(vec![]),
      }),
    ];
    let receiver = Calcit::Struct(CalcitStructValue {
      struct_ref: Arc::new(receiver_def),
      values: crate::calcit::empty_struct_values(),
    });

    let left_result = trait_call(
      &[Calcit::Trait(left), Calcit::tag("render"), receiver.clone()],
      &CallStackList::default(),
    )
    .expect("left origin call");
    let right_result =
      trait_call(&[Calcit::Trait(right), Calcit::tag("render"), receiver], &CallStackList::default()).expect("right origin call");
    assert_eq!(left_result, Calcit::Str(Arc::from("A")));
    assert_eq!(right_result, Calcit::Str(Arc::from("B")));
  }

  #[test]
  fn explicit_trait_runtime_rejects_duplicates_after_evaluating_arguments_once() {
    // Host-created tables bypass preprocessing. Exercise the evaluator, not
    // just trait_call with already evaluated arguments, to preserve effects.
    let _guard = crate::program::lock_program_test_state();
    let origin = Arc::new(CalcitTrait::new_runtime(
      EdnTag::new("Show"),
      vec![EdnTag::new("render")],
      vec![Arc::new(CalcitTypeAnnotation::DynFn)],
    ));
    let list = |items| Calcit::List(Arc::new(CalcitList::Vector(items)));
    let new_counter = |name: &str| Calcit::Ref(Arc::from(name), Arc::new(Mutex::new(Calcit::Number(0.0))));
    let arguments = new_counter("test.meta/dispatch-arguments");
    let calls = new_counter("test.meta/dispatch-candidates");
    let increment = |counter: &Calcit| {
      list(vec![
        Calcit::Syntax(CalcitSyntax::Reset, Arc::from("test.meta")),
        counter.clone(),
        list(vec![
          Calcit::Proc(CalcitProc::NativeAdd),
          list(vec![Calcit::Proc(CalcitProc::AtomDeref), counter.clone()]),
          Calcit::Number(1.0),
        ]),
      ])
    };
    let Calcit::Fn { mut info, .. } = constant_method("unused") else {
      unreachable!()
    };
    let method = Arc::make_mut(&mut info);
    method.args = Arc::new(CalcitFnArgs::Args(vec![
      CalcitLocal::track_sym(&Arc::from("self")),
      CalcitLocal::track_sym(&Arc::from("argument")),
    ]));
    method.call_shape = CalcitFnCallShape::fixed(2);
    method.arg_types = vec![crate::calcit::DYNAMIC_TYPE.clone(); 2];
    method.return_type = Arc::new(CalcitTypeAnnotation::Number);
    method.body = vec![increment(&calls)];
    let make_impl = |name| {
      Arc::new(CalcitImpl {
        name: EdnTag::new(name),
        origin: Some(origin.clone()),
        fields: Arc::new(vec![EdnTag::new("render")]),
        values: Arc::new(vec![Calcit::Fn {
          id: calcit::gen_core_id(),
          info: info.clone(),
        }]),
        associated_types: Arc::new(vec![]),
      })
    };
    let first = make_impl("First");
    let second = make_impl("Second");
    let make_receiver = |impls: Vec<Arc<CalcitImpl>>, is_enum| {
      let mut definition = CalcitStructDef::from_fields(EdnTag::new("Card"), vec![]);
      definition.impls = impls;
      if is_enum {
        let mut prototype = definition;
        prototype.fields = Arc::new(vec![EdnTag::new("card")]);
        prototype.field_types = Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone()]);
        let definition = CalcitEnumDef::from_struct(CalcitStructValue {
          struct_ref: Arc::new(prototype),
          values: Arc::from([list(vec![])]),
        })
        .expect("host enum definition");
        Calcit::Enum(CalcitEnumValue::new(
          Arc::new(Calcit::tag("card")),
          vec![],
          Some(Arc::new(definition)),
        ))
      } else {
        Calcit::Struct(CalcitStructValue {
          struct_ref: Arc::new(definition),
          values: crate::calcit::empty_struct_values(),
        })
      }
    };
    let invoke = |receiver, selected: &Arc<CalcitTrait>| {
      runner::evaluate_expr(
        &list(vec![
          Calcit::Proc(CalcitProc::NativeTraitCall),
          Calcit::Trait(selected.clone()),
          Calcit::tag("render"),
          receiver,
          increment(&arguments),
        ]),
        &CalcitScope::default(),
        "test.meta",
        &CallStackList::default(),
      )
    };
    let read = |counter: &Calcit| builtins::refs::atom_deref(std::slice::from_ref(counter)).unwrap();
    let mut expected_arguments = 0.0;
    let mut expected_calls = 0.0;
    for is_enum in [false, true] {
      // A control proves the candidate's observable effect really executes.
      invoke(make_receiver(vec![first.clone()], is_enum), &origin).expect("unique origin dispatch");
      expected_arguments += 1.0;
      expected_calls += 1.0;
      let before_calls = read(&calls);
      assert_eq!(read(&arguments), Calcit::Number(expected_arguments));
      assert_eq!(before_calls, Calcit::Number(expected_calls));
      for impls in [
        vec![first.clone(), second.clone()],
        vec![second.clone(), first.clone()],
        vec![first.clone(), first.clone()],
      ] {
        let error = invoke(make_receiver(impls, is_enum), &origin).expect_err("duplicate origins must reject at runtime");
        expected_arguments += 1.0;
        assert_eq!(error.code(), Some("E_DUPLICATE_TRAIT_IMPL"));
        assert!(error.msg.contains("duplicate impls"), "{error}");
        assert_eq!(read(&arguments), Calcit::Number(expected_arguments));
        assert_eq!(read(&calls), before_calls, "neither candidate may run");
      }
      let fresh = Arc::new(CalcitTrait::new_runtime(
        EdnTag::new("Show"),
        vec![EdnTag::new("render")],
        vec![Arc::new(CalcitTypeAnnotation::DynFn)],
      ));
      let error = invoke(make_receiver(vec![first.clone()], is_enum), &fresh).expect_err("stale origin cannot satisfy a fresh trait");
      expected_arguments += 1.0;
      assert!(error.msg.contains("cannot find impl"), "{error}");
      assert_eq!(read(&arguments), Calcit::Number(expected_arguments));
      assert_eq!(read(&calls), before_calls);
    }
  }

  #[test]
  fn generic_enum_where_bounds_accept_nominal_trait_values() {
    let _guard = crate::program::lock_program_test_state();
    let show_trait = Arc::new(CalcitTrait::new(EdnTag::new("Renderable"), vec![], vec![]));
    let result = new_named_enum_value(&[
      Calcit::EnumDef(Arc::new(shown_maybe_enum(show_trait.clone()))),
      Calcit::tag("some"),
      value_with_trait(show_trait),
    ]);

    assert!(result.is_ok(), "expected shown maybe creation to pass: {result:?}");
  }

  #[test]
  fn generic_enum_where_bounds_reject_missing_nominal_trait() {
    let _guard = crate::program::lock_program_test_state();
    let show_trait = Arc::new(CalcitTrait::new(EdnTag::new("Renderable"), vec![], vec![]));
    let err = new_named_enum_value(&[
      Calcit::EnumDef(Arc::new(shown_maybe_enum(show_trait))),
      Calcit::tag("some"),
      Calcit::Proc(CalcitProc::NativeResetGenSymIndex),
    ])
    .expect_err("expected shown maybe creation to fail on non-Show payload");

    assert!(
      err.msg.contains("does not satisfy `trait Renderable`") || err.msg.contains("does not satisfy `Renderable`"),
      "unexpected error: {err:?}"
    );
  }

  #[test]
  fn optional_core_impl_lookup_allows_embedding_without_core_entries() {
    let _guard = crate::program::lock_program_test_state();
    let impls = collect_optional_core_impls("&missing-test-core-impls", &CallStackList::default())
      .expect("missing core impl list should be treated as unavailable");
    assert!(impls.is_empty());
  }

  #[test]
  fn cirru_parse_errors_keep_detailed_context_in_the_error_value() {
    let invalid = Calcit::new_str(")");

    for (label, result) in [
      ("parse-cirru", parse_cirru(std::slice::from_ref(&invalid))),
      ("parse-cirru-list", parse_cirru_list(std::slice::from_ref(&invalid))),
    ] {
      let error = result.expect_err("invalid Cirru must fail");
      assert!(error.msg.contains(label), "missing operation name: {}", error.msg);
      assert!(
        error.msg.contains("Unexpected closing parenthesis"),
        "missing parser detail: {}",
        error.msg
      );
      assert!(error.msg.contains("line 1, column 1"), "missing source location: {}", error.msg);
    }
  }

  #[test]
  fn one_line_cirru_formatter_rejects_non_list_at_runtime() {
    for invalid in [Calcit::Number(1.0), Calcit::new_str("leaf")] {
      let error = format_cirru_one_liner(&[invalid]).expect_err("outer Cirru expression must be a list");
      assert_eq!(error.kind, CalcitErrKind::Type);
      assert!(
        error.msg.contains("format-cirru-one-liner expected a list"),
        "unexpected error: {error:?}"
      );
    }
  }

  #[test]
  fn cirru_formatters_reject_non_boolean_flags_at_runtime() {
    for invalid in [Calcit::Nil, Calcit::Number(0.0), Calcit::new_str("false")] {
      let error =
        format_cirru(&[Calcit::List(CalcitList::default().into()), invalid.clone()]).expect_err("host flags require Bool values");
      assert_eq!(error.kind, CalcitErrKind::Type);
      assert!(error.msg.contains("boolean inline option"));
      let error = format_cirru_edn(&[Calcit::Number(42.0), invalid]).expect_err("host flags require Bool values");
      assert_eq!(error.kind, CalcitErrKind::Type);
      assert!(error.msg.contains("boolean inline option"));
    }
  }

  #[test]
  fn turn_symbol_runtime_preserves_legacy_inputs_and_rejects_numbers() {
    let from_string = turn_symbol(&[Calcit::new_str("hello")]).expect("string converts to symbol");
    assert!(matches!(&from_string, Calcit::Symbol { sym, .. } if sym.as_ref() == "hello"));
    let from_tag = turn_symbol(&[Calcit::tag("hello")]).expect("legacy tag converts to symbol");
    assert!(matches!(&from_tag, Calcit::Symbol { sym, .. } if sym.as_ref() == "hello"));
    assert_eq!(
      turn_symbol(std::slice::from_ref(&from_string)).expect("legacy symbol remains a symbol"),
      from_string
    );
    let error = turn_symbol(&[Calcit::Number(42.0)]).expect_err("number must not convert to symbol");
    assert!(
      error.msg.contains("turn-symbol cannot convert to symbol"),
      "unexpected error: {error:?}"
    );
  }

  #[test]
  fn impl_traits_procs_reject_duplicate_nominal_origins() {
    let _guard = crate::program::lock_program_test_state();
    let show = Arc::new(CalcitTrait::new_runtime(
      EdnTag::new("Show"),
      vec![EdnTag::new("render")],
      vec![Arc::new(CalcitTypeAnnotation::DynFn)],
    ));
    let first = Calcit::Impl(Arc::new(CalcitImpl {
      name: EdnTag::new("FirstShow"),
      origin: Some(show.clone()),
      fields: Arc::new(vec![EdnTag::new("render")]),
      values: Arc::new(vec![constant_method("A")]),
      associated_types: Arc::new(vec![]),
    }));
    let second = Calcit::Impl(Arc::new(CalcitImpl {
      name: EdnTag::new("SecondShow"),
      origin: Some(show),
      fields: Arc::new(vec![EdnTag::new("render")]),
      values: Arc::new(vec![constant_method("B")]),
      associated_types: Arc::new(vec![]),
    }));

    let struct_def = CalcitStructDef::from_fields(EdnTag::new("Box"), vec![]);
    let mut proto = CalcitStructDef::from_fields(EdnTag::new("Choice"), vec![EdnTag::new("item")]);
    proto.field_types = Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone()]);
    let enum_def = CalcitEnumDef::from_struct(CalcitStructValue {
      struct_ref: Arc::new(proto),
      values: Arc::from([Calcit::List(Arc::new(CalcitList::default()))]),
    })
    .expect("enum def");

    for (label, res) in [
      (
        "struct-def",
        struct_impl_traits(&[Calcit::StructDef(Arc::new(struct_def)), first.clone(), second.clone()]),
      ),
      ("enum-def", enum_impl_traits(&[Calcit::EnumDef(Arc::new(enum_def)), first, second])),
    ] {
      let err = res.expect_err(&format!("{label} must reject duplicate nominal trait origin"));
      assert_eq!(err.code(), Some("E_DUPLICATE_TRAIT_IMPL"), "{label}: {err:?}");
    }
  }

  #[test]
  fn runtime_invoke_method_rejects_ambiguous_user_traits_without_executing_candidates() {
    let _guard = crate::program::lock_program_test_state();
    let trait_a = Arc::new(CalcitTrait::new_runtime(
      EdnTag::new("Alpha"),
      vec![EdnTag::new("render")],
      vec![Arc::new(CalcitTypeAnnotation::DynFn)],
    ));
    let trait_b = Arc::new(CalcitTrait::new_runtime(
      EdnTag::new("Beta"),
      vec![EdnTag::new("render")],
      vec![Arc::new(CalcitTypeAnnotation::DynFn)],
    ));
    let calls = Calcit::Ref(
      Arc::from("test.meta/runtime-ambiguous-calls"),
      Arc::new(Mutex::new(Calcit::Number(0.0))),
    );
    let Calcit::Fn { mut info, .. } = constant_method("unused") else {
      unreachable!()
    };
    let method = Arc::make_mut(&mut info);
    method.body = vec![Calcit::List(Arc::new(CalcitList::Vector(vec![
      Calcit::Syntax(CalcitSyntax::Reset, Arc::from("test.meta")),
      calls.clone(),
      Calcit::List(Arc::new(CalcitList::Vector(vec![
        Calcit::Proc(CalcitProc::NativeAdd),
        Calcit::List(Arc::new(CalcitList::Vector(vec![
          Calcit::Proc(CalcitProc::AtomDeref),
          calls.clone(),
        ]))),
        Calcit::Number(1.0),
      ]))),
    ])))];
    let make_impl = |name: &str, origin: Arc<CalcitTrait>| {
      Arc::new(CalcitImpl {
        name: EdnTag::new(name),
        origin: Some(origin),
        fields: Arc::new(vec![EdnTag::new("render")]),
        values: Arc::new(vec![Calcit::Fn {
          id: calcit::gen_core_id(),
          info: info.clone(),
        }]),
        associated_types: Arc::new(vec![]),
      })
    };
    let make_struct = |impls: Vec<Arc<CalcitImpl>>| {
      let mut def = CalcitStructDef::from_fields(EdnTag::new("Card"), vec![]);
      def.impls = impls;
      Calcit::Struct(CalcitStructValue {
        struct_ref: Arc::new(def),
        values: crate::calcit::empty_struct_values(),
      })
    };
    let make_enum = |impls: Vec<Arc<CalcitImpl>>| {
      let mut proto = CalcitStructDef::from_fields(EdnTag::new("Card"), vec![EdnTag::new("card")]);
      proto.field_types = Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone()]);
      proto.impls = impls;
      let def = CalcitEnumDef::from_struct(CalcitStructValue {
        struct_ref: Arc::new(proto),
        values: Arc::from([Calcit::List(Arc::new(CalcitList::default()))]),
      })
      .expect("enum def");
      Calcit::Enum(CalcitEnumValue {
        tag: Arc::new(Calcit::tag("card")),
        extra: vec![].into(),
        sum_type: Some(Arc::new(def)),
      })
    };

    for (label, receiver) in [
      (
        "struct-distinct",
        make_struct(vec![make_impl("AlphaA", trait_a.clone()), make_impl("BetaB", trait_b.clone())]),
      ),
      (
        "enum-distinct",
        make_enum(vec![make_impl("AlphaA", trait_a.clone()), make_impl("BetaB", trait_b)]),
      ),
    ] {
      let err = invoke_method("render", &[receiver], &CallStackList::default())
        .expect_err(&format!("{label} must fail with E_AMBIGUOUS_TRAIT_METHOD"));
      assert_eq!(err.code(), Some("E_AMBIGUOUS_TRAIT_METHOD"), "{label}: {err:?}");
      assert!(err.msg.contains("&trait-call"), "{label}: {err:?}");
    }

    for (label, receiver) in [
      (
        "struct-dup",
        make_struct(vec![make_impl("Alpha1", trait_a.clone()), make_impl("Alpha2", trait_a.clone())]),
      ),
      (
        "enum-dup",
        make_enum(vec![make_impl("Alpha1", trait_a.clone()), make_impl("Alpha2", trait_a)]),
      ),
    ] {
      let err = invoke_method("render", &[receiver], &CallStackList::default())
        .expect_err(&format!("{label} must fail with E_DUPLICATE_TRAIT_IMPL"));
      assert_eq!(err.code(), Some("E_DUPLICATE_TRAIT_IMPL"), "{label}: {err:?}");
    }

    assert_eq!(
      builtins::refs::atom_deref(std::slice::from_ref(&calls)).unwrap(),
      Calcit::Number(0.0),
      "ambiguous runtime dispatch must not invoke any candidate"
    );
  }

  #[test]
  fn runtime_impl_traits_enforces_requires_on_struct_values() {
    let parent = Arc::new(CalcitTrait::new_runtime(
      EdnTag::new("Parent"),
      vec![EdnTag::new("label")],
      vec![Arc::new(CalcitTypeAnnotation::DynFn)],
    ));
    let mut child_def = CalcitTrait::new_runtime(
      EdnTag::new("Child"),
      vec![EdnTag::new("greet")],
      vec![Arc::new(CalcitTypeAnnotation::DynFn)],
    );
    child_def.requires = Arc::new(vec![parent.clone()]);
    let child = Arc::new(child_def);

    let parent_impl = Calcit::Impl(Arc::new(CalcitImpl {
      name: EdnTag::new("ParentImpl"),
      origin: Some(parent),
      fields: Arc::new(vec![EdnTag::new("label")]),
      values: Arc::new(vec![constant_method("p")]),
      associated_types: Arc::new(vec![]),
    }));
    let child_impl = Calcit::Impl(Arc::new(CalcitImpl {
      name: EdnTag::new("ChildImpl"),
      origin: Some(child),
      fields: Arc::new(vec![EdnTag::new("greet")]),
      values: Arc::new(vec![constant_method("c")]),
      associated_types: Arc::new(vec![]),
    }));

    let plain_def = Calcit::StructDef(Arc::new(CalcitStructDef::from_fields(EdnTag::new("Widget"), vec![])));

    let err = struct_impl_traits(&[plain_def.clone(), child_impl.clone()]).expect_err("plain struct without parent must fail");
    assert_eq!(err.code(), Some("E_IMPL_MISSING_REQUIRED_TRAIT"), "{err:?}");

    let decorated = struct_impl_traits(&[plain_def, parent_impl]).expect("attach parent impl");
    struct_impl_traits(&[decorated, child_impl]).expect("decorated struct with parent impl attaches child impl");
  }

  #[test]
  fn try_parse_edn_value_rejects_wrong_arity_and_non_enum_args() {
    let arity_err = try_parse_edn_value(&[Calcit::new_str("do 1")]).expect_err("wrong arity should fail");
    assert_eq!(arity_err.kind, CalcitErrKind::Arity);
    assert!(arity_err.msg.contains("&try-parse-edn-value expected 3 arguments"));

    let type_err = try_parse_edn_value(&[Calcit::Nil, Calcit::Nil, Calcit::new_str("do 1")]).expect_err("non-enum args should fail");
    assert_eq!(type_err.kind, CalcitErrKind::Type);
    assert!(type_err.msg.contains("expected Result enum, EdnValue enum, and a string"));
  }

  #[test]
  fn extract_code_into_edn_rejects_any_box() {
    let boxed = Calcit::AnyBox(Arc::new(crate::calcit::CalcitAnyBox {
      type_key: Arc::from("number"),
      type_hash: crate::calcit::canonical_type_hash("number"),
      value: Calcit::Number(42.0),
    }));
    let err = extract_code_into_edn(&[boxed]).expect_err("AnyBox cannot be extracted as code");
    assert_eq!(err.kind, CalcitErrKind::Type);
    assert!(err.msg.contains("any-box"), "unexpected error: {}", err.msg);
  }

  #[test]
  fn struct_and_enum_defs_keep_trait_dispatch_separate_from_instance_impls() {
    let marker = Arc::new(CalcitTrait::new_runtime(
      EdnTag::new("CustomMarker"),
      vec![EdnTag::new("mark")],
      vec![Arc::new(CalcitTypeAnnotation::DynFn)],
    ));
    let marker_impl = Arc::new(CalcitImpl {
      name: EdnTag::new("MarkerImpl"),
      origin: Some(marker.clone()),
      fields: Arc::new(vec![EdnTag::new("mark")]),
      values: Arc::new(vec![constant_method("marked")]),
      associated_types: Arc::new(vec![]),
    });

    let mut struct_def = CalcitStructDef::from_fields(EdnTag::new("BoxDef"), vec![]);
    struct_def.impls = vec![marker_impl.clone()];
    let struct_def = Arc::new(struct_def);
    let struct_def_val = Calcit::StructDef(struct_def.clone());
    let struct_val = Calcit::Struct(CalcitStructValue {
      struct_ref: struct_def,
      values: crate::calcit::empty_struct_values(),
    });

    let mut enum_proto = CalcitStructDef::from_fields(EdnTag::new("ChoiceDef"), vec![EdnTag::new("a")]);
    enum_proto.field_types = Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone()]);
    enum_proto.impls = vec![marker_impl];
    let enum_def = Arc::new(
      CalcitEnumDef::from_struct(CalcitStructValue {
        struct_ref: Arc::new(enum_proto),
        values: Arc::from([Calcit::List(Arc::new(CalcitList::default()))]),
      })
      .expect("enum def"),
    );
    let enum_def_val = Calcit::EnumDef(enum_def.clone());
    let enum_val = Calcit::Enum(CalcitEnumValue {
      tag: Arc::new(Calcit::tag("a")),
      extra: vec![].into(),
      sum_type: Some(enum_def),
    });

    let trait_val = Calcit::Trait(marker);
    let mark_tag = Calcit::Tag(EdnTag::new("mark"));
    let stack = CallStackList::default();

    for (label, def_val, inst_val) in [("struct", &struct_def_val, &struct_val), ("enum", &enum_def_val, &enum_val)] {
      let err = trait_call(&[trait_val.clone(), mark_tag.clone(), def_val.clone()], &stack)
        .expect_err(&format!("{label} def must not dispatch instance trait impl"));
      assert!(err.msg.contains("cannot find impl for trait"), "{label}: {err}");

      let assert_err = assert_traits(&[def_val.clone(), trait_val.clone()], &stack)
        .expect_err(&format!("{label} def must not satisfy instance trait assertion"));
      assert!(assert_err.msg.contains("does not nominally implement"), "{label}: {assert_err}");

      assert_eq!(
        trait_call(&[trait_val.clone(), mark_tag.clone(), inst_val.clone()], &stack).unwrap(),
        Calcit::new_str("marked")
      );
      assert_eq!(assert_traits(&[inst_val.clone(), trait_val.clone()], &stack).unwrap(), *inst_val);
    }
  }

  #[test]
  fn with_type_slot_runtime_rejects_unescaped_calls() {
    let err = with_type_slot_runtime(&[Calcit::Number(1.0)]).expect_err("with-type-slot should not execute at runtime");
    assert_eq!(err.kind, CalcitErrKind::Unexpected);
    assert!(err.msg.contains("with-type-slot escaped preprocessing"), "{}", err.msg);
  }

  #[test]
  fn buffer_from_utf8_encodes_utf8_and_validates_arity_and_type() {
    assert_eq!(buffer_from_utf8(&[Calcit::new_str("")]).unwrap(), Calcit::Buffer(Vec::new().into()));
    assert_eq!(
      buffer_from_utf8(&[Calcit::new_str("abc")]).unwrap(),
      Calcit::Buffer(vec![0x61, 0x62, 0x63].into())
    );
    assert_eq!(
      buffer_from_utf8(&[Calcit::new_str("你好🚀")]).unwrap(),
      Calcit::Buffer("你好🚀".as_bytes().to_vec().into())
    );

    let zero_arity = buffer_from_utf8(&[]).expect_err("0 args should fail");
    assert_eq!(zero_arity.kind, CalcitErrKind::Arity);
    assert!(zero_arity.msg.contains("&buffer:from-utf8 expected 1 argument, got 0"));

    let two_arity = buffer_from_utf8(&[Calcit::new_str("a"), Calcit::new_str("b")]).expect_err("2 args should fail");
    assert_eq!(two_arity.kind, CalcitErrKind::Arity);
    assert!(two_arity.msg.contains("&buffer:from-utf8 expected 1 argument, got 2"));

    for bad in [
      Calcit::Number(1.0),
      Calcit::Nil,
      Calcit::tag("abc"),
      Calcit::Buffer(vec![1u8, 2u8].into()),
    ] {
      let type_err = buffer_from_utf8(&[bad]).expect_err("non-String should fail");
      assert_eq!(type_err.kind, CalcitErrKind::Type);
      assert!(type_err.msg.contains("&buffer:from-utf8 expected a String"));
    }
  }

  #[test]
  fn buffer_zero_args_and_buffer_count_validate_arity_and_type() {
    let empty = buffer(&[]).expect("0-arg &buffer should create an empty buffer");
    assert_eq!(empty, Calcit::Buffer(Vec::new().into()));
    assert_eq!(empty.to_string(), "(&buffer)");
    assert_eq!(buffer_count(&[empty]).unwrap(), Calcit::Number(0.0));
    assert_eq!(
      buffer_count(&[Calcit::Buffer(vec![0x0a, 0xff, 0x01].into())]).unwrap(),
      Calcit::Number(3.0)
    );

    let zero_arity = buffer_count(&[]).expect_err("0 args should fail");
    assert_eq!(zero_arity.kind, CalcitErrKind::Arity);
    assert!(zero_arity.msg.contains("&buffer:count expected 1 argument, got 0"));

    let two_arity =
      buffer_count(&[Calcit::Buffer(Vec::new().into()), Calcit::Buffer(Vec::new().into())]).expect_err("2 args should fail");
    assert_eq!(two_arity.kind, CalcitErrKind::Arity);
    assert!(two_arity.msg.contains("&buffer:count expected 1 argument, got 2"));

    for bad in [Calcit::Number(1.0), Calcit::Nil, Calcit::new_str("ff"), Calcit::tag("buf")] {
      let type_err = buffer_count(&[bad]).expect_err("non-Buffer should fail");
      assert_eq!(type_err.kind, CalcitErrKind::Type);
      assert!(type_err.msg.contains("&buffer:count expected a Buffer"));
    }
  }

  #[test]
  fn generate_id_honors_size_charset_and_validates_bounds() {
    let default_a = generate_id(&[]).expect("0-arg generate-id!");
    let default_b = generate_id(&[]).expect("0-arg generate-id! second call");
    assert_ne!(default_a, default_b);

    let Calcit::Str(sized) = generate_id(&[Calcit::Number(8.0)]).expect("1-arg generate-id!") else {
      panic!("expected string");
    };
    assert_eq!(sized.chars().count(), 8);

    let Calcit::Str(custom) = generate_id(&[Calcit::Number(12.0), Calcit::new_str("ab")]).expect("2-arg generate-id!") else {
      panic!("expected string");
    };
    assert_eq!(custom.chars().count(), 12);
    assert!(custom.chars().all(|c| c == 'a' || c == 'b'), "got {custom}");

    let Calcit::Str(empty_len) = generate_id(&[Calcit::Number(0.0), Calcit::new_str("ab")]).expect("0-length generate-id!") else {
      panic!("expected string");
    };
    assert!(empty_len.is_empty());

    let empty_charset = generate_id(&[Calcit::Number(4.0), Calcit::new_str("")]).expect_err("empty charset must fail");
    assert_eq!(empty_charset.kind, CalcitErrKind::Type);
    assert!(empty_charset.msg.contains("charset cannot be empty"));

    let bad_charset = generate_id(&[Calcit::Number(4.0), Calcit::Number(1.0)]).expect_err("non-string charset must fail");
    assert_eq!(bad_charset.kind, CalcitErrKind::Type);

    let neg_size = generate_id(&[Calcit::Number(-1.0)]).expect_err("negative size must fail");
    assert_eq!(neg_size.kind, CalcitErrKind::Type);

    let too_many = generate_id(&[Calcit::Number(4.0), Calcit::new_str("ab"), Calcit::Number(1.0)]).expect_err("3 args must fail");
    assert_eq!(too_many.kind, CalcitErrKind::Arity);
  }
}
