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

use crate::calcit::{Calcit, CalcitFnArgs, CalcitGenericBound, CalcitList, CalcitTypeAnnotation, LocatedWarning, NodeLocation};

use super::{ScopeTypes, gen_check_warning_code_at_with_types_and_hint};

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
  param_names: Option<&'a CalcitFnArgs>,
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

pub(in super::super) struct CallbackEffectMismatch {
  pub detail: String,
  pub hint: String,
}

fn format_callee_name(head_form: &Calcit) -> Option<String> {
  match head_form {
    Calcit::Import(import) => Some(format!("{}/{}", import.ns, import.def)),
    Calcit::Fn { info, .. } => Some(format!("{}/{}", info.def_ns, info.name)),
    Calcit::Local(local) => Some(local.sym.to_string()),
    Calcit::Symbol { sym, .. } => Some(sym.to_string()),
    Calcit::Proc(proc) => Some(proc.as_ref().to_owned()),
    Calcit::Method(name, _) => Some(format!(".{name}")),
    _ => None,
  }
}

pub(in super::super) fn callback_effect_mismatch_for_call(
  expected_type: &CalcitTypeAnnotation,
  actual_type: &CalcitTypeAnnotation,
  head_form: &Calcit,
  arg_idx: usize,
) -> Option<CallbackEffectMismatch> {
  let target = match format_callee_name(head_form) {
    Some(callee) => format!("arg {arg_idx} of `{callee}`"),
    None => format!("arg {arg_idx}"),
  };
  callback_effect_mismatch_for_target(expected_type, actual_type, &target, true)
}

pub(in super::super) fn callback_effect_mismatch_for_target(
  expected_type: &CalcitTypeAnnotation,
  actual_type: &CalcitTypeAnnotation,
  target: &str,
  allow_pass_hint: bool,
) -> Option<CallbackEffectMismatch> {
  let actual_fn = actual_type.resolve_to_fn()?;
  let expected_expanded = CalcitTypeAnnotation::expand_schema_alias(&Arc::new(expected_type.clone()));
  if matches!(expected_expanded.as_ref(), CalcitTypeAnnotation::DynFn) && actual_fn.is_pass_callback() {
    let detail = "`:pass` callback cannot escape into an erased `AnyFn` slot".to_owned();
    let hint = if allow_pass_hint {
      format!(
        "Replace `AnyFn` on {target} with a concrete `Fn` parameter marked `(:features :pass)` if it only invokes the callback while running without storing or returning it."
      )
    } else {
      format!(
        "A `:pass` callback cannot be stored in {target}; declare explicit `(:features ...)` on the callback parameter instead of `:pass`."
      )
    };
    return Some(CallbackEffectMismatch { detail, hint });
  }

  let expected_fn = expected_type.resolve_to_fn()?;
  let missing = expected_fn.unaccepted_effects_of(&actual_fn);
  if !missing.is_empty() {
    if actual_fn.is_pass_callback() && !expected_fn.is_pass_callback() {
      let detail = "`:pass` callback cannot escape into a non-`:pass` callable slot".to_owned();
      let hint = if allow_pass_hint {
        format!(
          "Mark the callback schema on {target} with `(:features :pass)` if it only invokes the callback while running without storing or returning it."
        )
      } else {
        format!(
          "A `:pass` callback cannot be stored in {target}; declare explicit `(:features ...)` on the callback parameter instead of `:pass`."
        )
      };
      return Some(CallbackEffectMismatch { detail, hint });
    }

    let missing_tags = missing.iter().map(|effect| format!("`:{effect}`")).collect::<Vec<_>>().join(", ");
    let combined = expected_fn.combined_effect_features_with(&actual_fn);
    let features_clause = format!(
      "(:features {})",
      combined.iter().map(|effect| format!(":{effect}")).collect::<Vec<_>>().join(" ")
    );
    let effect_word = if missing.len() == 1 { "effect" } else { "effects" };
    let detail = format!("callback carries disallowed {effect_word} {missing_tags}");
    let hint = if allow_pass_hint {
      format!(
        "Add `{features_clause}` to the callback schema on {target} (or `(:features :pass)` if it only forwards the callback synchronously), or remove the disallowed {effect_word} from the callback."
      )
    } else {
      format!("Add `{features_clause}` to the callback schema on {target}, or remove the disallowed {effect_word} from the callback.")
    };
    return Some(CallbackEffectMismatch { detail, hint });
  }

  if actual_fn.is_async_invocation() != expected_fn.is_async_invocation() {
    if actual_fn.is_async_invocation() {
      return Some(CallbackEffectMismatch {
        detail: "callback is `:async`, but parameter expects a synchronous callback".to_owned(),
        hint: format!(
          "Add `(:async true)` to the callback schema on {target} if an async callback is intended, or pass a synchronous callback."
        ),
      });
    }
    return Some(CallbackEffectMismatch {
      detail: "callback is synchronous, but parameter expects an `:async` callback".to_owned(),
      hint: format!("Pass an async callback or remove `(:async true)` from the callback schema on {target}."),
    });
  }

  None
}

pub(in super::super) fn append_callback_effect_mismatch_message(message: &mut String, mismatch: &CallbackEffectMismatch) {
  if message.contains('\n') {
    message.push_str("\n  Callback effect mismatch: ");
    message.push_str(&mismatch.detail);
  } else {
    message.push_str("; ");
    message.push_str(&mismatch.detail);
  }
}

fn is_core_result_type(ty: &CalcitTypeAnnotation) -> bool {
  let expanded = CalcitTypeAnnotation::expand_schema_alias(&Arc::new(ty.clone()));
  match expanded.as_ref() {
    CalcitTypeAnnotation::Enum(def, _) => def.definition_ref().map(AsRef::as_ref) == Some("calcit.core/Result"),
    CalcitTypeAnnotation::TypeRef(name, _) => matches!(name.trim_start_matches('\''), "Result" | "calcit.core/Result"),
    _ => false,
  }
}

/// Produce a concise, actionable 1-line provenance/fix hint for a type mismatch.
pub(super) fn type_mismatch_hint(
  expected_type: &CalcitTypeAnnotation,
  actual_type: &CalcitTypeAnnotation,
  context: Option<&str>,
) -> Option<String> {
  let expected_expanded = CalcitTypeAnnotation::expand_schema_alias(&Arc::new(expected_type.clone()));
  let actual_expanded = CalcitTypeAnnotation::expand_schema_alias(&Arc::new(actual_type.clone()));
  let expected_str = diagnostic_type_string(expected_type);
  let actual_str = diagnostic_type_string(actual_type);

  let specific = if expected_expanded.is_option_type()
    && !actual_expanded.is_option_type()
    && !matches!(actual_expanded.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    Some(format!(
      "wrap the value in `Option :some <val>` (or pass `Option :none`) to match `{expected_str}`"
    ))
  } else if is_core_result_type(actual_expanded.as_ref()) && !is_core_result_type(expected_expanded.as_ref()) {
    Some(format!(
      "unwrap the `Result` with `let?`, `match`, or `.unwrap-or` before using it as `{expected_str}`"
    ))
  } else if is_core_result_type(expected_expanded.as_ref())
    && !is_core_result_type(actual_expanded.as_ref())
    && !matches!(actual_expanded.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    Some(format!(
      "wrap the value in `Result :ok <val>` (or `Result :err <err>`) to match `{expected_str}`"
    ))
  } else if let CalcitTypeAnnotation::Ref(inner, _) = actual_expanded.as_ref()
    && !matches!(expected_expanded.as_ref(), CalcitTypeAnnotation::Ref(_, _))
  {
    Some(format!(
      "deref the `Ref` with `@<ref>` to read its `{}` value",
      diagnostic_type_string(inner.as_ref())
    ))
  } else if matches!(expected_expanded.as_ref(), CalcitTypeAnnotation::Ref(_, _))
    && !matches!(actual_expanded.as_ref(), CalcitTypeAnnotation::Ref(_, _))
    && !matches!(actual_expanded.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    Some(format!("wrap the value in `ref <val>` or pass an existing `{expected_str}` handle"))
  } else {
    None
  };

  match (context, specific) {
    (Some(ctx), Some(action)) => Some(format!("{ctx} expects `{expected_str}`; {action}")),
    (Some(ctx), None) => Some(format!("{ctx} is declared as `{expected_str}` (got `{actual_str}`)")),
    (None, Some(action)) => Some(action),
    (None, None) => None,
  }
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
      .and_then(|arg| super::preferred_argument_diagnostic_location(arg, self.file_ns, self.call_location.clone()))
      .or_else(|| self.call_location.clone());
    let mut message = append_js_ffi_type_hint(
      append_option_migration_hint(
        make_warning(arg_idx, &expected_str, &actual_str, expr_str),
        expected_type,
        actual_type,
      ),
      expected_type,
      actual_type,
    );
    let effect_mismatch = callback_effect_mismatch_for_call(expected_type, actual_type, self.head_form, arg_idx);
    if let Some(mismatch) = &effect_mismatch {
      append_callback_effect_mismatch_message(&mut message, mismatch);
    }
    let hint = effect_mismatch.map(|mismatch| mismatch.hint).or_else(|| {
      let param_context = self
        .param_names
        .and_then(|params| params.param_name_at(arg_idx.saturating_sub(1)))
        .map(|param_name| match format_callee_name(self.head_form) {
          Some(callee) => format!("parameter `{param_name}` of `{callee}`"),
          None => format!("parameter `{param_name}`"),
        });
      type_mismatch_hint(expected_type, actual_type, param_context.as_deref())
    });
    gen_check_warning_code_at_with_types_and_hint(
      message,
      self.warning_code,
      self.file_ns,
      warning_location,
      expected_str,
      actual_str,
      hint,
      self.check_warnings,
    );
  }
}
