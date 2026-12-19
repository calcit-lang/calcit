use std::collections::HashMap;
use std::ops::Rem;
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::builtins::meta::type_of;
use crate::calcit::type_annotation::{collect_runtime_type_bindings, validate_runtime_generic_where_bounds};
use crate::calcit::{
  Calcit, CalcitErr, CalcitErrKind, CalcitProc, CalcitStructDef, CalcitStructValue, CalcitTypeAnnotation, format_proc_examples_hint,
};

use super::fields::check_struct_field_write;

/// Create a loose struct from key-value pairs: `?{} :field1 val1 :field2 val2`
/// Fields are sorted alphabetically, mirroring named struct behaviour.
pub fn call_loose_struct(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len().rem(2) != 0 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "?{} expected pairs of :field value, but received:", xs);
  }
  let size = xs.len() / 2;
  // Collect (field, value) pairs, validate all keys are tags
  let mut pairs: Vec<(EdnTag, Calcit)> = Vec::with_capacity(size);
  for chunk in xs.chunks(2) {
    match &chunk[0] {
      Calcit::Tag(tag) => {
        pairs.push((tag.to_owned(), chunk[1].to_owned()));
      }
      other => {
        return CalcitErr::err_str(
          CalcitErrKind::Type,
          format!("?{{}} expected tag as field name, but received: {}", other.lisp_str()),
        );
      }
    }
  }
  // Sort by field name (struct fields are always sorted)
  pairs.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
  // Check for duplicate fields
  for i in 1..pairs.len() {
    if pairs[i].0 == pairs[i - 1].0 {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("?{{}} received duplicate field: :{}", pairs[i].0.ref_str()),
      );
    }
  }
  let fields: Vec<EdnTag> = pairs.iter().map(|(f, _)| f.to_owned()).collect();
  let values: Vec<Calcit> = pairs.into_iter().map(|(_, v)| v).collect();
  Ok(Calcit::Struct(CalcitStructValue::from_anonymous_pairs(fields, values)))
}

pub fn call_struct(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.is_empty() {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&%{{}} expected a StructDef, but received:", xs);
  }
  match &xs[0] {
    Calcit::StructDef(struct_def) => construct_struct_values(struct_def, &xs[1..]),
    Calcit::Struct(_) => CalcitErr::err_str(
      CalcitErrKind::Type,
      "&%{} requires a struct (from defstruct) as prototype, not a struct instance; use defstruct to define the type",
    ),
    a => {
      let msg = format!(
        "&%{{}} requires a struct as prototype, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStruct).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

fn construct_struct_values(struct_ref: &Arc<CalcitStructDef>, pairs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if !pairs.len().is_multiple_of(2) {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&%{{}} expected pairs, but received:", pairs);
  }
  let size = pairs.len() / 2;
  if size != struct_ref.fields.len() {
    return CalcitErr::err_str(
      CalcitErrKind::Arity,
      format!(
        "&%{{}} unexpected number of fields. Expected {}, but received {}",
        struct_ref.fields.len(),
        size
      ),
    );
  }
  let mut values: Vec<Option<Calcit>> = vec![None; struct_ref.fields.len()];
  let mut seen_positions: Vec<bool> = vec![false; struct_ref.fields.len()];
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();

  for idx in 0..size {
    let k_idx = idx * 2;
    let v_idx = k_idx + 1;
    match &pairs[k_idx] {
      Calcit::Tag(s) => match struct_ref.index_of(s.ref_str()) {
        Some(pos) => {
          if seen_positions[pos] {
            return CalcitErr::err_str(CalcitErrKind::Type, format!("&%{{{{}}}} duplicate field: :{}", s.ref_str()));
          }
          seen_positions[pos] = true;
          check_struct_field_write(struct_ref, pos, &pairs[v_idx], "&%{}")?;
          if let Some(expected_type) = struct_ref.field_types.get(pos) {
            collect_runtime_type_bindings(&pairs[v_idx], expected_type.as_ref(), &mut bindings);
          }
          values[pos] = Some(pairs[v_idx].clone());
        }
        None => {
          return CalcitErr::err_str(
            CalcitErrKind::Type,
            format!("&%{{}} unexpected field `{s}` for struct: {:?}", struct_ref.fields),
          );
        }
      },
      Calcit::Symbol { sym: s, .. } | Calcit::Str(s) => match struct_ref.index_of(s) {
        Some(pos) => {
          if seen_positions[pos] {
            return CalcitErr::err_str(CalcitErrKind::Type, format!("&%{{{{}}}} duplicate field: :{s}"));
          }
          seen_positions[pos] = true;
          check_struct_field_write(struct_ref, pos, &pairs[v_idx], "&%{}")?;
          if let Some(expected_type) = struct_ref.field_types.get(pos) {
            collect_runtime_type_bindings(&pairs[v_idx], expected_type.as_ref(), &mut bindings);
          }
          values[pos] = Some(pairs[v_idx].clone());
        }
        None => {
          return CalcitErr::err_str(
            CalcitErrKind::Type,
            format!("&%{{}} unexpected field `{s}` for struct: {:?}", struct_ref.fields),
          );
        }
      },
      a => {
        let msg = format!(
          "&%{{}} requires field in string/tag, but received: {}",
          type_of(std::slice::from_ref(a))?.lisp_str()
        );
        let hint = format_proc_examples_hint(&CalcitProc::NativeStruct).unwrap_or_default();
        return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
      }
    }
  }

  if let Err(msg) = validate_runtime_generic_where_bounds(&bindings, struct_ref.where_bounds.as_ref()) {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&%{{}} failed generic where-bound validation for `{}`: {msg}", struct_ref.name),
    );
  }

  let concrete_values = values
    .into_iter()
    .map(|slot| slot.expect("every struct field position was populated"))
    .collect::<Vec<_>>();
  Ok(Calcit::Struct(CalcitStructValue::from_values(
    struct_ref.to_owned(),
    concrete_values,
  )))
}

pub fn struct_from_map(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:from-map expected 2 arguments, but received:", xs);
  }
  // first argument must be a Struct prototype
  let struct_ref: Arc<CalcitStructDef> = match &xs[0] {
    Calcit::StructDef(s) => s.to_owned(),
    a => {
      let msg = format!(
        "&struct:from-map requires a struct as prototype, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructFromMap).unwrap_or_default();
      return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
    }
  };
  match &xs[1] {
    Calcit::Map(ys) => {
      // Reuse complete construction, including duplicate normalized keys,
      // deep field validation and existing generic where-bound checks.
      let mut args = Vec::with_capacity(ys.size() * 2);
      for (k, v) in ys {
        match k {
          Calcit::Str(_) | Calcit::Tag(_) => {
            args.push(k.clone());
            args.push(v.clone());
          }
          a => {
            let msg = format!(
              "&struct:from-map requires field in string/tag, but received: {}",
              type_of(std::slice::from_ref(a))?.lisp_str()
            );
            let hint = format_proc_examples_hint(&CalcitProc::NativeStructFromMap).unwrap_or_default();
            return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
          }
        }
      }
      construct_struct_values(&struct_ref, &args)
    }
    b => {
      let msg = format!(
        "&struct:from-map requires a map as second argument, but received: {}",
        type_of(std::slice::from_ref(b))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructFromMap).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

pub fn extend_as(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 4 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:extend-as expected 4 arguments, but received:", xs);
  }
  match (xs.first(), xs.get(1), xs.get(2), xs.get(3)) {
    (Some(Calcit::Struct(struct_value)), Some(n), Some(a), Some(new_value)) => match a {
      Calcit::Str(s) | Calcit::Symbol { sym: s, .. } => match struct_value.index_of(s) {
        Some(_pos) => CalcitErr::err_str(CalcitErrKind::Unexpected, format!("&struct:extend-as field `{s}` already existed")),
        None => match struct_value.extend_field(&EdnTag(s.to_owned()), n, new_value) {
          Ok(new_struct) => Ok(Calcit::Struct(new_struct)),
          Err(e) => Err(CalcitErr::use_str(CalcitErrKind::Unexpected, e)),
        },
      },
      Calcit::Tag(s) => match struct_value.index_of(s.ref_str()) {
        Some(_pos) => CalcitErr::err_str(CalcitErrKind::Unexpected, format!("&struct:extend-as field `{s}` already existed")),
        None => match struct_value.extend_field(s, n, new_value) {
          Ok(new_struct) => Ok(Calcit::Struct(new_struct)),
          Err(e) => Err(CalcitErr::use_str(CalcitErrKind::Unexpected, e)),
        },
      },
      a => {
        let msg = format!(
          "&struct:extend-as requires a field in string/tag, but received: {} for struct: {:?}",
          type_of(std::slice::from_ref(a))?.lisp_str(),
          struct_value.struct_ref.fields
        );
        let hint = format_proc_examples_hint(&CalcitProc::NativeStructExtendAs).unwrap_or_default();
        CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
      }
    },
    (Some(a), ..) => {
      let msg = format!(
        "&struct:extend-as requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructExtendAs).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    (None, ..) => CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:extend-as expected 4 arguments, but received:", xs),
  }
}
