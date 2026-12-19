//! Type checking module.
//!
//! Implements the **checking direction** of bidirectional type checking:
//! given expected parameter types (from function/proc signatures),
//! validate that actual argument types conform.
//!
//! Key entry points:
//! - `check_proc_arg_types` — check built-in proc call arguments
//! - `check_core_fn_arg_types` — check core arithmetic fn arguments
//! - `check_local_fn_call_arg_types` — check local fn variable call arguments
//! - `check_user_fn_arg_types` — check user-defined fn call arguments
//! - `check_function_return_type` — check fn body return type vs declaration
//! - `detect_return_type_hint_from_processed_body` — extract hint-fn return type

mod arg_loop;
mod bounds;
mod call_checks;
mod returns;
mod specialization;

#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::sync::Arc;

use crate::calcit::{Calcit, CalcitGenericBound, CalcitList, CalcitTypeAnnotation, LocatedWarning, NodeLocation};

use super::{ScopeTypes, gen_check_warning_code_at_with_types};

pub(super) use arg_loop::is_non_hashable_function_type;
use arg_loop::{
  ValueIdentityRole, check_arg_types_loop, check_arg_types_loop_with_declared, check_hashable_collection_keys,
  check_host_value_identity, proc_value_identity_positions, receiver_collection_value_identity_positions,
};

pub(super) use bounds::{check_enum_method_where_bounds, check_fn_where_bounds};
use bounds::{
  check_generic_trait_bounds, check_generic_trait_bounds_with_declared, is_core_direct_struct_update_call,
  is_core_public_predicate_method_call, is_core_tuple_nth_call,
};

pub(crate) use call_checks::{
  check_core_fn_arg_types, check_local_fn_call_arg_types, check_proc_arg_types, check_recur_arg_types,
  check_resolved_fn_call_arg_types, check_user_fn_arg_types,
};
pub(super) use call_checks::{
  check_fn_call_arity, check_method_call_arg_types, check_method_call_arg_types_with_declared, check_reset_arg_types,
};

use returns::collection_literal_matches;
pub(super) use returns::{
  body_tail_tuple_evidence, callback_tail_tuple, callback_tail_tuple_evidence, expression_has_known_mismatch, expression_is_proven_for,
  may_rebind_local,
};
pub(crate) use returns::{check_function_return_type, detect_return_type_hint_from_processed_body};

pub(super) use specialization::{
  carry_callback_slot_features, core_callback_refresh_arity, is_direct_struct_receiver, specialize_collection_fold_expected_types,
  specialize_collection_sort_expected_types, specialize_core_callback_expected_types, specialize_core_expected_types,
  specialize_proc_callback_expected_types,
};
use specialization::{expected_types_with_rest, specialize_core_rest_type, split_trailing_rest_type};

// ---------------------------------------------------------------------------
// Unified arg-type checking loop
// ---------------------------------------------------------------------------

struct CheckContext<'a> {
  head_form: &'a Calcit,
  is_core_nth: bool,
  args: &'a CalcitList,
  expected_types: &'a [Arc<CalcitTypeAnnotation>],
  generics: &'a [Arc<str>],
  where_bounds: &'a [CalcitGenericBound],
  scope_types: &'a ScopeTypes,
  file_ns: &'a str,
  call_location: Option<NodeLocation>,
  warning_code: &'static str,
  check_warnings: &'a RefCell<Vec<LocatedWarning>>,
}

fn append_js_ffi_type_hint(mut message: String, expected_type: &CalcitTypeAnnotation, actual_type: &CalcitTypeAnnotation) -> String {
  if actual_type.host_target() == Some(crate::ffi_boundary::HostTarget::Js)
    && matches!(expected_type, CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Fn(_))
  {
    message.push_str(
      "; for a JavaScript function value, first bind it to a local with `let`, then guard that local with `fn?`; guarding an import name directly does not narrow it. This proves only callable kind (open Fn), not parameter, return or async contracts",
    );
    if matches!(expected_type, CalcitTypeAnnotation::Fn(_)) {
      message.push_str("; this concrete signature still requires an accurately declared and tested typed FFI boundary");
    }
  } else if diagnostic_type_string(actual_type).contains(":js-object") {
    message.push_str(
      "; JS FFI values stay opaque after JsNullish checks, so validate/convert the value or use `unsafe-coerce` only at a trusted boundary",
    );
  }
  message
}

pub(super) fn diagnostic_type_string(annotation: &CalcitTypeAnnotation) -> String {
  match annotation {
    CalcitTypeAnnotation::List(_)
    | CalcitTypeAnnotation::Tuple(_)
    | CalcitTypeAnnotation::Map(_, _)
    | CalcitTypeAnnotation::Set(_)
    | CalcitTypeAnnotation::Ref(_, _) => annotation.describe(),
    _ => annotation.to_brief_string(),
  }
}

pub(crate) const LIST_APPLY_MIGRATION_HINT: &str = "\n  Migration: List.apply requires one shared input type T and one shared output type U across the function list. Normalize the input/functions to T -> U, or split heterogeneous transformations into separate calls.";

fn append_option_migration_hint(
  mut message: String,
  expected_type: &CalcitTypeAnnotation,
  actual_type: &CalcitTypeAnnotation,
) -> String {
  if actual_type.is_option_type() && !expected_type.is_option_type() {
    message.push_str(&format!(
      "; inferred type `{}` is an Option rather than its payload; use a matching typed `*-or` query helper when available or `.unwrap-or` for a safe default, or native `match` to handle both variants before passing it here",
      diagnostic_type_string(actual_type)
    ));
  }
  message
}

pub(crate) struct CallTypeCheckInfo<'a> {
  pub file_ns: &'a str,
  pub def_name: &'a str,
  pub call_location: Option<NodeLocation>,
}

impl<'a> CheckContext<'a> {
  fn emit_warning(
    &self,
    arg_idx: usize,
    expected_type: &CalcitTypeAnnotation,
    actual_type: &CalcitTypeAnnotation,
    make_warning: impl Fn(usize, &str, &str, String) -> String,
  ) {
    let expected_str = diagnostic_type_string(expected_type);
    let actual_str = diagnostic_type_string(actual_type);
    let expr_str = format!(
      "{} {}",
      self.head_form,
      self.args.iter().map(|a| format!("{a}")).collect::<Vec<_>>().join(" ")
    );
    let warning_location = self
      .args
      .get(arg_idx - 1)
      .and_then(Calcit::get_location)
      .or_else(|| self.call_location.clone());
    gen_check_warning_code_at_with_types(
      append_js_ffi_type_hint(
        append_option_migration_hint(
          make_warning(arg_idx, &expected_str, &actual_str, expr_str),
          expected_type,
          actual_type,
        ),
        expected_type,
        actual_type,
      ),
      self.warning_code,
      self.file_ns,
      warning_location,
      expected_str,
      actual_str,
      self.check_warnings,
    );
  }
}
