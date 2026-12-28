//! Receiver and arity validation for fold-based collection helpers
//! (`any?`, `every?`, `each`) and public collection updates (`assoc`, `dissoc`).

use std::{
  cell::{Cell, RefCell},
  sync::Arc,
};

use crate::{
  calcit::{self, Calcit, CalcitErr, CalcitErrKind, CalcitFn, CalcitList, CalcitSyntax, CalcitTypeAnnotation, NodeLocation},
  call_stack::CallStackList,
};

use super::{
  super::{
    LocatedWarning, REQUIRE_ASSERTION_PROOF, ScopeTypes, gen_check_warning_code_at, should_emit_project_source_lint,
    strict_types_enabled,
    type_checking::{CallTypeCheckInfo, diagnostic_type_string, is_direct_struct_receiver},
    type_inference::resolve_type_value,
  },
  has_core_trait_impl,
};

/// Returns an error description when a receiver is statically known not to be
/// one of the runtime collection types (`List`, `Set`, `Map`, or `Tuple`)
/// accepted by fold-based traversal helpers (`any?`, `every?`, `each`).
/// Open receivers (`Dynamic`, `Never`, unbound type variables/slots, etc.)
/// return `None` so explicit open boundaries retain runtime checks.
pub(super) fn fold_collection_receiver_error(receiver_type: &Arc<CalcitTypeAnnotation>) -> Option<String> {
  use CalcitTypeAnnotation as T;
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(receiver_type);
  let iterable_trait = calcit::CalcitTrait::new_reference("calcit.core/Iterable");
  if expanded.satisfies_trait_bound(&iterable_trait) {
    return None;
  }
  let unsupported = || {
    Some(format!(
      "expects a List, Set, Map, or Tuple collection receiver, but got `{}`",
      expanded.to_brief_string()
    ))
  };
  match expanded.as_ref() {
    T::List(_) | T::Set(_) | T::Map(_, _) | T::Tuple(_) => None,
    T::Dynamic | T::Never | T::TypeVar(_) | T::TypeSlot(_) | T::TraitSet(_) => None,
    T::Nullable(inner) => fold_collection_receiver_error(inner),
    T::TypeRef(..) => {
      if let Some(union_def) = expanded.resolve_to_union() {
        let Ok(members) = union_def.checked_members() else {
          return None;
        };
        if !members.is_empty()
          && members
            .iter()
            .all(|member| fold_collection_receiver_error(&member.annotation).is_some())
        {
          return unsupported();
        }
        None
      } else if expanded.resolve_to_struct().is_some() || expanded.resolve_to_enum().is_some() {
        unsupported()
      } else {
        None
      }
    }
    T::Union(_) | T::TraitDef(_) | T::ImplDef(_) => None,
    T::OpenFamily(_) if expanded.open_family_name().is_none() => None,
    T::Macro(_) | T::Syntax(_) | T::Variadic(_) => None,
    _ => unsupported(),
  }
}

/// Reject `any?` / `every?` / `each` calls whose receiver is provably not a
/// `List`, `Set`, `Map`, or `Tuple`, while keeping `Dynamic` / open boundaries
/// on the runtime path.
pub(in super::super) fn reject_strict_unsupported_fold_collection_receiver(
  head: &Calcit,
  arg: &Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  if !(strict_types_enabled() || REQUIRE_ASSERTION_PROOF.with(Cell::get)) || !should_emit_project_source_lint(file_ns) {
    return Ok(());
  }
  if let Some(receiver_ty) = resolve_type_value(arg, scope_types)
    && let Some(reason) = fold_collection_receiver_error(&receiver_ty)
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("call to `{head}` {reason}"),
      "E_FN_ARG_TYPE_MISMATCH",
      call_stack,
      super::super::preferred_argument_diagnostic_location(arg, file_ns, call_location),
    ));
  }
  Ok(())
}

/// Whether a receiver type stays open/polymorphic for public collection update checks.
fn is_open_collection_update_receiver(receiver_type: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  match receiver_type {
    T::Dynamic | T::Never | T::TypeVar(_) | T::TraitSet(_) | T::TypeSlot(_) => true,
    T::TypeRef(..) => {
      receiver_type.resolve_to_struct().is_none()
        && receiver_type.resolve_to_enum().is_none()
        && receiver_type.resolve_to_union().is_none()
        && receiver_type.resolve_to_external_object_trait_with_ref().is_none()
    }
    _ => false,
  }
}

/// Validate closed receivers, receiver-specific arities, and static Struct key kinds
/// for `calcit.core/assoc` and `calcit.core/dissoc`.
/// Returns `true` when a blocking receiver/arity/key error was emitted so callers
/// can skip redundant follow-up parameter diagnostics.
pub(in super::super) fn check_collection_update_call(
  fn_info: &CalcitFn,
  head_form: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_info: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) -> bool {
  use CalcitTypeAnnotation as T;

  if fn_info.def_ns.as_ref() != calcit::CORE_NS {
    return false;
  }
  let op = fn_info.name.as_ref();
  if !matches!(op, "assoc" | "dissoc") {
    return false;
  }
  let Some(receiver) = args.first() else {
    return false;
  };
  if matches!(receiver, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
    return false;
  }
  let Some(raw_receiver_type) = resolve_type_value(receiver, scope_types) else {
    return false;
  };
  let receiver_type = CalcitTypeAnnotation::expand_value_type_aliases(&raw_receiver_type);
  if is_open_collection_update_receiver(receiver_type.as_ref()) {
    return false;
  }

  let has_unresolved_spread = args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)));
  let is_list = receiver_type.is_list_or_homogeneous_tuple();
  let is_map = matches!(receiver_type.as_ref(), T::Map(_, _));
  let expr_str = || {
    format!(
      "{head_form} {}",
      args.iter().map(|arg| format!("{arg}")).collect::<Vec<_>>().join(" ")
    )
  };
  let receiver_location =
    || super::super::preferred_argument_diagnostic_location(receiver, call_info.file_ns, call_info.call_location.clone());
  let emit_receiver_error = |expected_desc: &str| {
    let actual_str = diagnostic_type_string(receiver_type.as_ref());
    gen_check_warning_code_at(
      format!(
        "[Error] Function `calcit.core/{op}` arg 1 expects {expected_desc}, but got `{actual_str}` in call at {}/{}\n  Expression: `{}`",
        call_info.file_ns,
        call_info.def_name,
        expr_str(),
      ),
      "E_FN_ARG_TYPE_MISMATCH",
      call_info.file_ns,
      receiver_location(),
      check_warnings,
    );
    true
  };

  if op == "dissoc" {
    if has_core_trait_impl(receiver_type.as_ref(), "calcit.core/Dissociable") {
      return false;
    }
    if !is_list && !is_map {
      return emit_receiver_error("a List or Map receiver");
    }
    if !has_unresolved_spread {
      let required = if is_list {
        calcit::ProcArity { min: 2, max: Some(2) }
      } else {
        calcit::ProcArity { min: 2, max: None }
      };
      if !required.accepts(args.len()) {
        gen_check_warning_code_at(
          format!(
            "[Error] Function `{head_form}` expects {} args, got {} in call at {}/{}",
            required.describe_expected(),
            args.len(),
            call_info.file_ns,
            call_info.def_name,
          ),
          "E_ARITY",
          call_info.file_ns,
          call_info.call_location.clone().or_else(receiver_location),
          check_warnings,
        );
        return true;
      }
    }
    return false;
  }

  let is_struct = is_direct_struct_receiver(receiver_type.as_ref()) || receiver_type.open_family_name() == Some("AnyStruct");
  let has_custom_assoc = has_core_trait_impl(receiver_type.as_ref(), "calcit.core/Associable");
  let is_enum = matches!(receiver_type.as_ref(), T::Enum(..)) || receiver_type.resolve_to_enum().is_some();

  if !is_list && !is_map && !is_struct && !is_enum && !has_custom_assoc {
    return emit_receiver_error("a List, Map, Struct, or Enum receiver");
  }

  // `assoc` on a plain Struct (without explicit `Associable` impl) requires a Tag or String field key at runtime (`&struct:assoc`).
  if is_struct
    && !has_custom_assoc
    && !has_unresolved_spread
    && let Some(key_arg) = args.get(1)
    && !matches!(key_arg, Calcit::Tag(_) | Calcit::Str(_) | Calcit::Symbol { .. })
    && let Some(raw_key_type) = resolve_type_value(key_arg, scope_types)
  {
    let key_type = CalcitTypeAnnotation::expand_value_type_aliases(&raw_key_type);
    if !is_open_collection_update_receiver(key_type.as_ref())
      && !key_type.is_compatible_with(&T::Tag)
      && !key_type.is_compatible_with(&T::String)
    {
      let receiver_str = diagnostic_type_string(receiver_type.as_ref());
      let actual_str = diagnostic_type_string(key_type.as_ref());
      gen_check_warning_code_at(
        format!(
          "[Error] Function `calcit.core/assoc` arg 2 expects type `:tag` or `:string` for Struct receiver `{receiver_str}`, but got `{actual_str}` in call at {}/{}\n  Expression: `{}`",
          call_info.file_ns,
          call_info.def_name,
          expr_str(),
        ),
        "E_FN_ARG_TYPE_MISMATCH",
        call_info.file_ns,
        super::super::preferred_argument_diagnostic_location(key_arg, call_info.file_ns, call_info.call_location.clone()),
        check_warnings,
      );
      return true;
    }
  }

  false
}
