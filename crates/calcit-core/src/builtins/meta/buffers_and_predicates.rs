use crate::calcit::{Calcit, CalcitErr, CalcitErrKind, CalcitSyntax};

use super::cirru_format::result_from_parse;
use super::type_of;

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

/// Construct an immutable Buffer from a List of byte numbers using `&buffer`'s numeric byte conversion semantics.
pub fn buffer_from_bytes(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Arity,
      format!("&buffer:from-bytes expected 1 argument, got {}", xs.len()),
    ));
  }
  let [Calcit::List(list)] = xs else {
    let msg = format!(
      "&buffer:from-bytes expected a List, but received: {}",
      type_of(std::slice::from_ref(&xs[0]))?.lisp_str(),
    );
    return Err(CalcitErr::use_str(CalcitErrKind::Type, msg));
  };
  let mut buf: Vec<u8> = Vec::with_capacity(list.len());
  for item in list.iter() {
    match item {
      Calcit::Number(n) => {
        buf.push(n.round() as u8);
      }
      _ => {
        return Err(CalcitErr::use_str(
          CalcitErrKind::Type,
          format!("&buffer:from-bytes expected a List of numbers, but received: {item}"),
        ));
      }
    }
  }
  Ok(Calcit::Buffer(buf.into()))
}

/// Convert an immutable Buffer into a List of byte numbers (`0..=255`).
pub fn buffer_to_bytes(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Arity,
      format!("&buffer:to-bytes expected 1 argument, got {}", xs.len()),
    ));
  }
  let [Calcit::Buffer(bytes)] = xs else {
    let msg = format!(
      "&buffer:to-bytes expected a Buffer, but received: {}",
      type_of(std::slice::from_ref(&xs[0]))?.lisp_str(),
    );
    return Err(CalcitErr::use_str(CalcitErrKind::Type, msg));
  };
  let items: Vec<Calcit> = bytes.iter().map(|b| Calcit::Number(f64::from(*b))).collect();
  Ok(Calcit::from(items))
}

fn unary_predicate(xs: &[Calcit], proc_name: &str, predicate: impl FnOnce(&Calcit) -> bool) -> Result<Calcit, CalcitErr> {
  if xs.len() != 1 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, format!("{proc_name} expected 1 argument, but received:"), xs);
  }
  Ok(Calcit::Bool(predicate(&xs[0])))
}

pub fn list_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  unary_predicate(xs, "list?", |v| matches!(v, Calcit::List(_)))
}

pub fn tag_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  unary_predicate(xs, "tag?", |v| matches!(v, Calcit::Tag(_)))
}

pub fn symbol_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  unary_predicate(xs, "symbol?", |v| matches!(v, Calcit::Symbol { .. }))
}

pub fn nil_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  unary_predicate(xs, "nil?", |v| matches!(v, Calcit::Nil))
}

pub fn string_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  unary_predicate(xs, "string?", |v| matches!(v, Calcit::Str(_)))
}

pub fn map_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  unary_predicate(xs, "map?", |v| matches!(v, Calcit::Map(_)))
}

pub fn number_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  unary_predicate(xs, "number?", |v| matches!(v, Calcit::Number(_)))
}

pub fn bool_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  unary_predicate(xs, "bool?", |v| matches!(v, Calcit::Bool(_)))
}

pub fn set_question(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  unary_predicate(xs, "set?", |v| matches!(v, Calcit::Set(_)))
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
  unary_predicate(xs, "fn?", |v| matches!(v, Calcit::Fn { .. } | Calcit::Proc(_)))
}

pub fn is_spreading_mark(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  unary_predicate(xs, "is-spreading-mark?", |v| {
    matches!(v, Calcit::Syntax(CalcitSyntax::ArgSpread, _))
  })
}
