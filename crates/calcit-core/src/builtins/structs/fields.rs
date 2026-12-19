use std::ops::Rem;

use crate::builtins::core_enum_value;
use crate::builtins::meta::type_of;
use crate::calcit::data_shape::field_write_shape;
use crate::calcit::{
  Calcit, CalcitErr, CalcitErrKind, CalcitProc, CalcitStructDef, CalcitStructValue, CalcitTypeAnnotation, brief_type_of_value,
  format_proc_examples_hint, value_matches_type_annotation,
};

/// Direct indexed access to a struct field: `&struct:nth struct_value index`
/// This is the optimized path emitted by the preprocessor when the field index is known at compile time.
pub fn struct_nth(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  // Accept 2 or 3 args: (struct, idx) or (struct, idx, :field-tag)
  // The optional field tag guards generated code against stale schema indices.
  if xs.len() < 2 || xs.len() > 3 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:nth expected 2-3 arguments, but received:", xs);
  }
  match (&xs[0], &xs[1]) {
    (Calcit::Struct(CalcitStructValue { values, struct_ref }), Calcit::Number(n)) => {
      let idx = checked_struct_index(*n, "&struct:nth")?;
      if idx < values.len() {
        if let Some(field) = xs.get(2) {
          let Calcit::Tag(field_tag) = field else {
            return CalcitErr::err_str(
              CalcitErrKind::Type,
              format!("&struct:nth expected an optional field tag, but received: {}", field.lisp_str()),
            );
          };
          let Some(expected_tag) = struct_ref.fields.get(idx) else {
            return CalcitErr::err_str(
              CalcitErrKind::Arity,
              format!("&struct:nth struct `{}` is missing field metadata at index {idx}", struct_ref.name),
            );
          };
          if expected_tag != field_tag {
            return CalcitErr::err_str(
              CalcitErrKind::Type,
              format!("&struct:nth index {idx} expects field `:{expected_tag}`, but received `:{field_tag}`"),
            );
          }
        }
        Ok(values[idx].to_owned())
      } else {
        CalcitErr::err_str(
          CalcitErrKind::Arity,
          format!(
            "&struct:nth index {} out of range for struct `{}` with {} fields",
            idx,
            struct_ref.name,
            values.len()
          ),
        )
      }
    }
    (a, b) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!(
        "&struct:nth expected (struct, number), but received: {} {}",
        a.lisp_str(),
        b.lisp_str()
      ),
    ),
  }
}

/// Get the field tag (name) at a given index: `&struct:field-tag struct_value index`
pub fn struct_field_tag(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.len() != 2 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:field-tag expected 2 arguments, but received:", xs);
  }
  match (&xs[0], &xs[1]) {
    (Calcit::Struct(CalcitStructValue { struct_ref, .. }), Calcit::Number(n)) => {
      let idx = *n as usize;
      if idx < struct_ref.fields.len() {
        Ok(Calcit::Tag(struct_ref.fields[idx].to_owned()))
      } else {
        CalcitErr::err_str(
          CalcitErrKind::Arity,
          format!(
            "&struct:field-tag index {} out of range for struct `{}` with {} fields",
            idx,
            struct_ref.name,
            struct_ref.fields.len()
          ),
        )
      }
    }
    (a, b) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!(
        "&struct:field-tag expected (struct, number), but received: {} {}",
        a.lisp_str(),
        b.lisp_str()
      ),
    ),
  }
}

/// Direct indexed assoc on a struct field: `&struct:assoc-at struct_value index :field value`
/// This is the optimized path emitted by the preprocessor when the field index is known at compile time.
pub fn struct_assoc_at(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  // 4 args: (struct, idx, :field-tag, value)
  // Keep the field tag as a runtime consistency check so a stale index cannot
  // silently update an adjacent field after schema drift.
  if xs.len() != 4 {
    return CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:assoc-at expected 4 arguments, but received:", xs);
  }
  match (&xs[0], &xs[1], &xs[2]) {
    (Calcit::Struct(CalcitStructValue { struct_ref, values }), Calcit::Number(n), Calcit::Tag(field_tag)) => {
      let idx = checked_struct_index(*n, "&struct:assoc-at")?;
      if idx < values.len() {
        let Some(expected_tag) = struct_ref.fields.get(idx) else {
          return CalcitErr::err_str(
            CalcitErrKind::Arity,
            format!(
              "&struct:assoc-at struct `{}` is missing field metadata at index {idx}",
              struct_ref.name
            ),
          );
        };
        if expected_tag != field_tag {
          return CalcitErr::err_str(
            CalcitErrKind::Type,
            format!("&struct:assoc-at index {idx} expects field `:{expected_tag}`, but received `:{field_tag}`"),
          );
        }
        check_struct_field_write(struct_ref, idx, &xs[3], "&struct:assoc-at")?;
        let mut new_values = values.to_vec();
        xs[3].clone_into(&mut new_values[idx]);
        Ok(Calcit::Struct(CalcitStructValue::from_values(struct_ref.to_owned(), new_values)))
      } else {
        CalcitErr::err_str(
          CalcitErrKind::Arity,
          format!(
            "&struct:assoc-at index {} out of range for struct `{}` with {} fields",
            idx,
            struct_ref.name,
            values.len()
          ),
        )
      }
    }
    (a, b, field) => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!(
        "&struct:assoc-at expected (struct, number, tag), but received: {} {} {}",
        a.lisp_str(),
        b.lisp_str(),
        field.lisp_str()
      ),
    ),
  }
}

/// Optimized `&struct:with` — field indices pre-resolved at compile time.
/// Args: (struct, idx1, :tag1, val1, idx2, :tag2, val2, ...)
/// Tags are carried for JS codegen; Rust runtime uses indices directly.
pub fn struct_with_at(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  if xs.is_empty() || !(xs.len() - 1).is_multiple_of(3) {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&struct:with-at expected (struct, idx, tag, val, ...) triples, but received:",
      xs,
    );
  }
  match &xs[0] {
    Calcit::Struct(CalcitStructValue { struct_ref, values }) => {
      let mut new_values = values.to_vec();
      let triple_count = (xs.len() - 1) / 3;
      for i in 0..triple_count {
        let base = 1 + i * 3;
        match (&xs[base], &xs[base + 1]) {
          (Calcit::Number(n), Calcit::Tag(field_tag)) => {
            let idx = checked_struct_index(*n, "&struct:with-at")?;
            if idx < new_values.len() {
              let Some(expected_tag) = struct_ref.fields.get(idx) else {
                return CalcitErr::err_str(
                  CalcitErrKind::Arity,
                  format!(
                    "&struct:with-at struct `{}` is missing field metadata at index {idx}",
                    struct_ref.name
                  ),
                );
              };
              if expected_tag != field_tag {
                return CalcitErr::err_str(
                  CalcitErrKind::Type,
                  format!("&struct:with-at index {idx} expects field `:{expected_tag}`, but received `:{field_tag}`"),
                );
              }
              check_struct_field_write(struct_ref, idx, &xs[base + 2], "&struct:with-at")?;
              xs[base + 2].clone_into(&mut new_values[idx]);
            } else {
              return CalcitErr::err_str(
                CalcitErrKind::Arity,
                format!(
                  "&struct:with-at index {} out of range for struct `{}` with {} fields",
                  idx,
                  struct_ref.name,
                  new_values.len()
                ),
              );
            }
          }
          (index, field) => {
            return CalcitErr::err_str(
              CalcitErrKind::Type,
              format!(
                "&struct:with-at expected number index and tag, but received: {} {}",
                index.lisp_str(),
                field.lisp_str()
              ),
            );
          }
        }
      }
      Ok(Calcit::Struct(CalcitStructValue::from_values(struct_ref.to_owned(), new_values)))
    }
    a => CalcitErr::err_str(
      CalcitErrKind::Type,
      format!("&struct:with-at expected a struct value, but received: {}", a.lisp_str()),
    ),
  }
}

fn checked_struct_index(value: f64, operation: &str) -> Result<usize, CalcitErr> {
  if !value.is_finite() || value < 0.0 || value.fract() != 0.0 || value > usize::MAX as f64 {
    return Err(CalcitErr::use_str(
      CalcitErrKind::Type,
      format!("{operation} expected a non-negative integer index, but received: {value}"),
    ));
  }
  Ok(value as usize)
}

/// Takes a struct value and flattened key-value pairs, updates the struct, and raises an error when a key does not exist.
pub fn struct_with(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let args_size = xs.len();
  if args_size < 3 {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&struct:with expected at least 3 arguments, but received:",
      xs,
    );
  }
  match &xs[0] {
    Calcit::Struct(struct_value @ CalcitStructValue { struct_ref, values: v0 }) => {
      if (args_size - 1).rem(2) == 0 {
        let size = (args_size - 1) / 2;
        let mut values: Vec<Calcit> = v0.to_vec();

        for idx in 0..size {
          let k_idx = idx * 2 + 1;
          let v_idx = k_idx + 1;
          match &xs[k_idx] {
            Calcit::Tag(s) => match struct_value.index_of(s.ref_str()) {
              Some(pos) => {
                check_dynamic_struct_field_write(struct_ref, pos, &xs[v_idx], "&struct:with")?;
                xs[v_idx].clone_into(&mut values[pos]);
              }
              None => {
                return CalcitErr::err_str(
                  CalcitErrKind::Type,
                  format!("&struct:with unexpected field `{s}` for struct: {:?}", struct_ref.fields),
                );
              }
            },
            Calcit::Symbol { sym: s, .. } | Calcit::Str(s) => match struct_value.index_of(s) {
              Some(pos) => {
                check_dynamic_struct_field_write(struct_ref, pos, &xs[v_idx], "&struct:with")?;
                xs[v_idx].clone_into(&mut values[pos]);
              }
              None => {
                return CalcitErr::err_str(
                  CalcitErrKind::Type,
                  format!("&struct:with unexpected field `{s}` for struct: {:?}", struct_ref.fields),
                );
              }
            },
            a => {
              let msg = format!(
                "&struct:with requires field in string/tag, but received: {}",
                type_of(std::slice::from_ref(a))?.lisp_str()
              );
              let hint = format_proc_examples_hint(&CalcitProc::NativeStructWith).unwrap_or_default();
              return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
            }
          }
        }

        Ok(Calcit::Struct(CalcitStructValue::from_values(struct_ref.to_owned(), values)))
      } else {
        CalcitErr::err_nodes(CalcitErrKind::Arity, "&struct:with expected pairs, but received:", xs)
      }
    }
    a => {
      let msg = format!(
        "&struct:with requires a struct value as prototype, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructWith).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
  }
}

/// Checked non-throwing struct field update returning `Result<S, String>`.
/// Returns `Result :ok updated` when receiver is a struct and all `(field, value)` pairs
/// name existing fields whose values pass declared field type checks; otherwise returns
/// `Result :err message` without raising.
pub fn try_struct_with(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  let args_size = xs.len();
  if args_size < 3 || !(args_size - 1).is_multiple_of(2) {
    return CalcitErr::err_nodes(
      CalcitErrKind::Arity,
      "&struct:try-with expected a struct and one or more key/value pairs, but received:",
      xs,
    );
  }
  let result_err = |msg: String| core_enum_value::value("Result", "err", vec![Calcit::new_str(msg)]);
  match &xs[0] {
    Calcit::Struct(struct_value @ CalcitStructValue { struct_ref, values: v0 }) => {
      let size = (args_size - 1) / 2;
      let mut values: Vec<Calcit> = v0.to_vec();

      for idx in 0..size {
        let k_idx = idx * 2 + 1;
        let v_idx = k_idx + 1;
        let field_name: &str = match &xs[k_idx] {
          Calcit::Tag(s) => s.ref_str(),
          Calcit::Symbol { sym: s, .. } | Calcit::Str(s) => s.as_ref(),
          a => {
            return result_err(format!(
              "&struct:try-with requires field in string/tag, but received: {}",
              type_of(std::slice::from_ref(a))?.lisp_str()
            ));
          }
        };
        let Some(pos) = struct_value.index_of(field_name) else {
          return result_err(format!(
            "&struct:try-with unexpected field `{field_name}` for struct: {:?}",
            struct_ref.fields
          ));
        };
        if let Err(err) = check_dynamic_struct_field_write(struct_ref, pos, &xs[v_idx], "&struct:try-with") {
          return result_err(err.msg);
        }
        xs[v_idx].clone_into(&mut values[pos]);
      }

      core_enum_value::value(
        "Result",
        "ok",
        vec![Calcit::Struct(CalcitStructValue::from_values(struct_ref.to_owned(), values))],
      )
    }
    a => result_err(format!(
      "&struct:try-with requires a struct value as prototype, but received: {}",
      type_of(std::slice::from_ref(a))?.lisp_str()
    )),
  }
}

pub fn get(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match (xs.first(), xs.get(1)) {
    (Some(Calcit::Struct(struct_value @ CalcitStructValue { values, struct_ref })), Some(a)) => {
      let field_name = match a {
        Calcit::Str(k) | Calcit::Symbol { sym: k, .. } => k.as_ref(),
        Calcit::Tag(k) => k.ref_str(),
        a => {
          let msg = format!(
            "&struct:get requires a field in string/tag, but received: {}",
            type_of(std::slice::from_ref(a))?.lisp_str()
          );
          let hint = format_proc_examples_hint(&CalcitProc::NativeStructGet).unwrap_or_default();
          return CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint);
        }
      };
      match struct_value.index_of(field_name) {
        Some(idx) => Ok(values[idx].to_owned()),
        None => CalcitErr::err_str(
          CalcitErrKind::Type,
          format!("&struct:get struct `{}` does not define field `:{field_name}`", struct_ref.name),
        ),
      }
    }
    (Some(_), None) => {
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructGet).unwrap_or_default();
      CalcitErr::err_nodes_with_hint(CalcitErrKind::Arity, "&struct:get expected 2 arguments, but received:", xs, hint)
    }
    (Some(a), Some(_)) => {
      let msg = format!(
        "&struct:get requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructGet).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    (None, ..) => {
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructGet).unwrap_or_default();
      CalcitErr::err_nodes_with_hint(CalcitErrKind::Arity, "&struct:get expected 2 arguments, but received:", xs, hint)
    }
  }
}

/// Struct construction and updates share the declared field's runtime validation.
pub(super) fn check_struct_field_write(
  struct_ref: &CalcitStructDef,
  pos: usize,
  value: &Calcit,
  operation: &str,
) -> Result<(), CalcitErr> {
  validate_struct_field_write(struct_ref, pos, value, operation, false)
}

/// Unresolved writes cannot borrow the static evidence of indexed lowering.
fn check_dynamic_struct_field_write(
  struct_ref: &CalcitStructDef,
  pos: usize,
  value: &Calcit,
  operation: &str,
) -> Result<(), CalcitErr> {
  validate_struct_field_write(struct_ref, pos, value, operation, true)
}

fn scalar_field_write_evidence(value: &Calcit, expected: &CalcitTypeAnnotation) -> Option<bool> {
  use CalcitTypeAnnotation as T;
  match expected {
    T::Never
    | T::Dynamic
    | T::JsObject
    | T::DynFn
    | T::Nil
    | T::Unit
    | T::Bool
    | T::Number
    | T::Numeric(_)
    | T::String
    | T::Symbol
    | T::Tag
    | T::Buffer
    | T::BufList(_)
    | T::CirruQuote
    | T::FfiResource => Some(value_matches_type_annotation(value, expected)),
    T::OpenFamily(crate::calcit::OpenTypeFamily::Struct) => Some(value_matches_type_annotation(value, expected)),
    T::Nullable(inner) => {
      if matches!(value, Calcit::Nil) {
        Some(true)
      } else {
        scalar_field_write_evidence(value, inner)
      }
    }
    _ => None,
  }
}

pub(crate) fn validate_struct_field_write(
  struct_ref: &CalcitStructDef,
  pos: usize,
  value: &Calcit,
  operation: &str,
  require_evidence: bool,
) -> Result<(), CalcitErr> {
  // Reuse the decoder's data contract, without decoding/coercing the value.
  // Construction/indexed calls retain their legacy fallback; unresolved
  // name-based writes require an actual proof and cannot use that fallback.
  if let Some(expected) = struct_ref.field_types.get(pos)
    && let Some(shape) = field_write_shape(struct_ref, pos)
    && (!require_evidence || shape.proves_dynamic_write())
  {
    return shape.validate_value(value).map_err(|error| {
      CalcitErr::use_str(
        CalcitErrKind::Type,
        format!(
          "{operation} field :{} expects type {}: {error}",
          struct_ref.fields[pos],
          expected.to_brief_string()
        ),
      )
    });
  }
  if require_evidence {
    let expected = struct_ref.field_types.get(pos);
    return match expected.and_then(|expected| scalar_field_write_evidence(value, expected)) {
      Some(true) => Ok(()),
      result => Err(CalcitErr::use_str(
        CalcitErrKind::Type,
        format!(
          "{operation} field :{} expects type {}: {}",
          struct_ref.fields[pos],
          expected.map_or_else(|| "unresolved".to_owned(), |expected| expected.to_brief_string()),
          if result.is_none() {
            "cannot validate this dynamic write; use a statically proved field update"
          } else {
            "assigned value does not satisfy the field contract"
          },
        ),
      )),
    };
  }
  if let Some(expected_type) = struct_ref.field_types.get(pos)
    && !matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic)
    && !value_matches_type_annotation(value, expected_type)
  {
    return CalcitErr::err_str(
      CalcitErrKind::Type,
      format!(
        "{operation} field `{}` expects type `{}`, but received `{}` ({})",
        struct_ref.fields.get(pos).map(|field| field.ref_str()).unwrap_or("?"),
        expected_type.to_brief_string(),
        brief_type_of_value(value),
        value.lisp_str()
      ),
    )
    .map(|_| ());
  }
  Ok(())
}

pub fn assoc(xs: &[Calcit]) -> Result<Calcit, CalcitErr> {
  match (xs.first(), xs.get(1), xs.get(2)) {
    (Some(Calcit::Struct(struct_value @ CalcitStructValue { struct_ref, values })), Some(a), Some(b)) => match a {
      Calcit::Str(s) | Calcit::Symbol { sym: s, .. } => match struct_value.index_of(s) {
        Some(pos) => {
          check_dynamic_struct_field_write(struct_ref, pos, b, "&struct:assoc")?;
          let mut new_values = values.to_vec();
          b.clone_into(&mut new_values[pos]);
          Ok(Calcit::Struct(CalcitStructValue::from_values(struct_ref.to_owned(), new_values)))
        }
        None => CalcitErr::err_str(
          CalcitErrKind::Type,
          format!("&struct:assoc invalid field `{s}` for struct: {:?}", struct_ref.fields),
        ),
      },
      Calcit::Tag(s) => match struct_value.index_of(s.ref_str()) {
        Some(pos) => {
          check_dynamic_struct_field_write(struct_ref, pos, b, "&struct:assoc")?;
          let mut new_values = values.to_vec();
          b.clone_into(&mut new_values[pos]);
          Ok(Calcit::Struct(CalcitStructValue::from_values(struct_ref.to_owned(), new_values)))
        }
        None => CalcitErr::err_str(
          CalcitErrKind::Type,
          format!("&struct:assoc invalid field `{s}` for struct: {:?}", struct_ref.fields),
        ),
      },
      a => {
        let msg = format!(
          "&struct:assoc requires a field in string/tag, but received: {} for struct: {:?}",
          type_of(std::slice::from_ref(a))?.lisp_str(),
          struct_ref.fields
        );
        let hint = format_proc_examples_hint(&CalcitProc::NativeStructAssoc).unwrap_or_default();
        CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
      }
    },
    (Some(_), None, _) | (Some(_), Some(_), None) => {
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructAssoc).unwrap_or_default();
      CalcitErr::err_nodes_with_hint(CalcitErrKind::Arity, "&struct:assoc expected 3 arguments, but received:", xs, hint)
    }
    (Some(a), Some(_), Some(_)) => {
      let msg = format!(
        "&struct:assoc requires a struct value, but received: {}",
        type_of(std::slice::from_ref(a))?.lisp_str()
      );
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructAssoc).unwrap_or_default();
      CalcitErr::err_str_with_hint(CalcitErrKind::Type, msg, hint)
    }
    (None, ..) => {
      let hint = format_proc_examples_hint(&CalcitProc::NativeStructAssoc).unwrap_or_default();
      CalcitErr::err_nodes_with_hint(CalcitErrKind::Arity, "&struct:assoc expected 3 arguments, but received:", xs, hint)
    }
  }
}
