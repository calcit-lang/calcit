use crate::builtins::option_value;
use crate::calcit::type_annotation::{collect_runtime_type_bindings, validate_runtime_generic_where_bounds};
use crate::{
  calcit::{
    Calcit, CalcitEnumDef, CalcitEnumValue, CalcitErr, CalcitErrKind, CalcitList, CalcitProc, CalcitStructValue, CalcitTypeAnnotation,
    brief_type_of_value, format_proc_examples_hint, value_matches_type_annotation,
  },
  util::number::f64_to_usize,
};

use std::sync::Arc;

use super::{qualify_in_definition_namespace, type_of};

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
