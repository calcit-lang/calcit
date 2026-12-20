//! Method resolution, inlining, validation, macro contracts, and static method contracts.
//!
//! Submodules:
//! - `inlining` — polymorphic specialization, method/trait call inlining, runtime/static callable resolution
//! - `validation` — method call validation, retired method migration hints, callable checks
//! - `macro_contracts` — macro syntax contract, arity, input, and expansion result validation
//! - `dispatch` — impl/trait lookup, dynamic dispatch classification, candidate resolution
//! - `contracts` — static method descriptors, contracts, and predicate dispatch

mod contracts;
mod dispatch;
mod inlining;
mod macro_contracts;
mod validation;

pub(super) use contracts::{
  PredicateTarget, checked_predicate_method, describe_type, find_method_entry_for_type, public_predicate_dispatch,
  scoped_static_method_contract, static_method_contract_with_impls,
};
pub use contracts::{
  StaticMethodContract, StaticMethodDescriptor, core_function_accepts_receiver, static_method_contract, static_method_contracts,
  static_method_descriptors,
};

pub(super) use dispatch::{
  DynamicDispatchReceiverCause, ImplMethodCandidate, ImplMethodResolution, TraitMethodResolution, ambiguous_impl_method_error,
  annotation_dynamic_weight, classify_dynamic_dispatch_receiver, collect_trait_method_names,
  core_impl_list_symbol_from_type_annotation, dynamic_nominal_method_requirement, get_impls_from_type, impl_candidate_origin,
  is_builtin_method_candidate, is_dynamic_annotation, is_trait_annotation, reachable_dispatch_traits, resolve_core_impls,
  resolve_impl_method, resolve_trait_method, selected_trait_method, trait_list_for_receiver, trait_list_from_type,
};
pub use dispatch::{find_trait_field_type, static_implemented_traits, type_statically_implements_trait};

pub(super) use inlining::{
  build_inlined_call, bundled_predicate_guards, lower_static_struct_assoc, pick_callable_from_method_entry,
  qualify_trait_bound_method_call, static_struct_field_tag, try_inline_method_call, try_inline_trait_call,
  try_specialize_polymorphic_call,
};
pub use inlining::{resolve_runtime_method_callable, resolve_static_trait_callable};

pub(super) use macro_contracts::{
  core_condition_macro_defers_bool_input, is_definition_syntax, is_tail_polymorphic_rest_input, macro_input_contract,
  validate_macro_args_arity, validate_macro_call_inputs, validate_macro_expansion_result,
};

pub(super) use validation::{
  check_callable_type, reject_retired_method_call, retired_method_migration, retired_trait_reachable_method_migration,
  validate_method_call, warn_on_dynamic_call_head,
};

#[cfg(test)]
pub(super) use contracts::refined_impl_method_schema;
#[cfg(test)]
pub(super) use inlining::{nominal_callable_owner_deps, nominal_callable_scope_name, synthesize_nominal_impl_callable};
#[cfg(test)]
pub(super) use validation::is_callable_type;
