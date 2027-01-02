//! Pre-Perceus small non-recursive helper function inlining for [`TypedProgram`].
//!
//! Delegates to shared [`calcit_core::typed_ir_opt::inline::inline_helpers_with_hooks`]
//! using [`calcit_core::typed_ir_opt::InlineConfig::wasm_phase2`] (`max_callee_nodes = 96`,
//! `max_caller_nodes = 512`, 2 bottom-up passes, cross-module inlining) together with
//! Perceus WASM ABI boundary compatibility checks (`wasm_val_type`, ownership, unions,
//! nullable representation) and type-evidence merging.

use calcit_core::typed_ir_opt::{InlineConfig, InlineHooks, inline_helpers_with_hooks};

use super::*;

pub(super) fn inline_small_helpers_in_program(program: &mut TypedProgram) {
  let config = InlineConfig::wasm_phase2();
  let hooks = InlineHooks {
    extra_def_blocks_inline: Some(&is_polymorphic_template_def),
    extra_ty_blocks_inline: Some(&ty_has_poly_or_any_enum),
    boundary_types_compatible: Some(&boundary_types_compatible),
    merge_type_evidence: Some(&merge_type_evidence),
  };
  let _ = inline_helpers_with_hooks(program, &config, &hooks);
}

fn boundary_types_compatible(formal: &CalcitTypeAnnotation, actual: &CalcitTypeAnnotation) -> bool {
  let f = unwrap_schema_alias(formal);
  let f_ref = f.as_deref().unwrap_or(formal);
  let a = unwrap_schema_alias(actual);
  let a_ref = a.as_deref().unwrap_or(actual);
  if matches!(f_ref, CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic)
    || matches!(a_ref, CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic)
  {
    return false;
  }
  wasm_val_type(f_ref) == wasm_val_type(a_ref)
    && classify_ownership(f_ref) == classify_ownership(a_ref)
    && resolve_union_def(f_ref).is_some() == resolve_union_def(a_ref).is_some()
    && matches!(f_ref, CalcitTypeAnnotation::Nullable(_)) == matches!(a_ref, CalcitTypeAnnotation::Nullable(_))
}
