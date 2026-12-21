//! Nominal type checks, definition safety checks, and method/trait argument validation.
//!
//! Submodules:
//! - `diagnostics` — warning emission helpers, call location derivation, and `recur` checks
//! - `type_safety` — opaque handle guards, Perceus ref-safety (cyclic ref), and hashable collection checks
//! - `struct_enum` — struct/enum construction, field access, raw primitive guards, and struct update checks
//! - `method_calls` — method argument checking, receiver bindings, and explicit trait call validation

mod diagnostics;
mod method_calls;
mod struct_enum;
mod type_safety;

pub(super) use diagnostics::{
  check_recur_args_in_expr, check_recur_tail_position, derive_call_expr_location, derive_list_call_expr_location,
  gen_check_warning_with_location_code, warn_on_invalid_builtin_import,
};
pub(crate) use diagnostics::{
  gen_check_warning_code, gen_check_warning_code_at, gen_check_warning_code_at_with_types,
  gen_check_warning_code_at_with_types_and_hint,
};

pub(super) use method_calls::{
  check_struct_method_args, expected_method_argument_types, method_receiver_bindings, preferred_source_call_location,
  reject_or_warn_on_dynamic_trait_call, validate_explicit_trait_call,
};

pub(super) use struct_enum::{
  check_and_lower_specialized_struct_update, check_field_in_struct, check_field_in_struct_at, check_struct_construction_fields,
  check_struct_field_access, check_struct_update_fields, lift_struct_literal_options, reject_raw_primitive_in_strict_source,
  reject_unproven_struct_update, struct_constructor_field_name,
};
pub(crate) use struct_enum::{check_enum_construction, lift_option_field_payload};

pub use type_safety::{PerceusRefSafeModeGuard, perceus_ref_safe_mode};
pub(super) use type_safety::{
  reject_cyclic_ref_types_in_definition, reject_non_hashable_collection_types_in_definition,
  reject_opaque_component_handle_construction, reject_opaque_js_callable_construction,
  reject_opaque_native_async_capability_construction,
};
