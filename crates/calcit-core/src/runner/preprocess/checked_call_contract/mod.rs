//! Receiver-specialized contracts shared by checking, inference, rewriting,
//! and lowering for polymorphic collection calls.

mod callbacks;
mod case_selection;
mod collection_checks;
mod contracts;

#[cfg(test)]
mod tests_checks;
#[cfg(test)]
mod tests_contracts;

use std::{collections::HashSet, sync::Arc};

use crate::calcit::{self, Calcit, CalcitTypeAnnotation};

use super::{ScopeTypes, type_inference::resolve_type_value};

pub(crate) use case_selection::{instantiate_fn_case_expected_types, select_fn_case};
pub(super) use collection_checks::{check_collection_update_call, reject_strict_unsupported_fold_collection_receiver};
pub(crate) use contracts::{checked_call_contract_arity, resolve_checked_call_contract};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckedCallLowering {
  CoreDef(&'static str),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CheckedCallContract {
  /// Bound checking evidence. Syntax-member collections intentionally keep
  /// this open while still carrying their proven lowering target.
  pub expected_types: Option<Vec<Arc<CalcitTypeAnnotation>>>,
  pub return_type: Arc<CalcitTypeAnnotation>,
  pub lowering: Option<CheckedCallLowering>,
}

impl CheckedCallContract {
  pub(super) fn checked(expected_types: Vec<Arc<CalcitTypeAnnotation>>, return_type: Arc<CalcitTypeAnnotation>) -> Self {
    Self {
      expected_types: Some(expected_types),
      return_type,
      lowering: None,
    }
  }

  pub(super) fn with_lowering(mut self, lowering: CheckedCallLowering) -> Self {
    self.lowering = Some(lowering);
    self
  }
}

pub(super) fn fn_type(args: Vec<Arc<CalcitTypeAnnotation>>, return_type: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::from_function_parts(args, return_type))
}

pub(super) fn type_var(name: &str) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(name)))
}

pub(super) fn has_core_trait_impl(receiver: &CalcitTypeAnnotation, trait_ref: &str) -> bool {
  receiver.has_attached_trait_impl(&calcit::CalcitTrait::new_reference(trait_ref))
}

/// SyntaxList parameters become nested List<Syntax> members in macro bodies.
/// Their shape is syntax evidence, not a runtime value callback contract.
pub(super) fn is_syntax_member(annotation: &CalcitTypeAnnotation) -> bool {
  match annotation {
    CalcitTypeAnnotation::Syntax(_) => true,
    CalcitTypeAnnotation::List(member) => is_syntax_member(member),
    _ => false,
  }
}

pub(super) fn resolve_concrete_type(expr: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  resolve_type_value(expr, scope_types).map(resolve_bound_type_slot_chain)
}

/// Follow concrete type-slot bindings while leaving unresolved or cyclic slots
/// open for compatibility handling by the caller.
pub(crate) fn resolve_bound_type_slot_chain(mut type_value: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let mut resolving_slots = HashSet::new();
  while let CalcitTypeAnnotation::TypeSlot(name) = type_value.as_ref() {
    if !resolving_slots.insert(name.clone()) {
      break;
    }
    let Some(bound) = calcit::resolve_type_slot(name) else {
      break;
    };
    type_value = bound;
  }
  type_value
}

pub(super) fn field_type_has_unbound_struct_var(field_type: &Arc<CalcitTypeAnnotation>, receiver_type: &CalcitTypeAnnotation) -> bool {
  let field_vars = crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(field_type));
  if field_vars.is_empty() {
    return false;
  }
  let receiver_vars = crate::calcit::type_annotation::free_type_variable_names(receiver_type.applied_nominal_args());
  field_vars.iter().any(|name| !receiver_vars.contains(name))
}
