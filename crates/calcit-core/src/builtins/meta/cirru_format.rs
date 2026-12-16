use crate::{
  calcit::{
    self, Calcit, CalcitErr, CalcitErrKind, CalcitImport, CalcitLocal, CalcitProc, CalcitSymbolInfo, GEN_NS, GENERATED_DEF,
    format_proc_examples_hint,
  },
  codegen::gen_ir::dump_code,
  data::{
    cirru::{self, cirru_to_calcit},
    data_to_calcit,
    edn::{self, edn_to_calcit},
  },
  util::number::f64_to_usize,
};

use cirru_parser::Cirru;
use std::sync::Arc;

use super::{new_named_enum_value, type_of};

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
pub(super) fn result_from_parse(result_type: &Calcit, parsed: Result<Calcit, String>) -> Result<Calcit, CalcitErr> {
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
