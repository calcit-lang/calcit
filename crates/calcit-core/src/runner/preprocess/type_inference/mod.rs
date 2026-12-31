//! Type inference / synthesis module.
//!
//! Pure bottom-up type inference: given an expression, synthesize its type
//! without any "expected type" context flowing in. This corresponds to the
//! **synthesis** direction in bidirectional type checking.
//!
//! Key entry points:
//! - `resolve_type_value` — resolve the type of an already-preprocessed expression
//! - `infer_type_from_expr` — synthesize a type for an arbitrary expression
//! - `resolve_enum_value` / `resolve_struct_value` — resolve data definitions

mod branches;
mod calls;
mod expr;
mod generics;
mod nominal;
mod procs;
mod traits;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use crate::calcit::type_annotation::code_declares_data_definition;
use crate::{
  calcit::{self, Calcit, CalcitFnTypeAnnotation, CalcitTypeAnnotation},
  program,
};

use super::{ScopeTypes, lookup_source_backed_trait_def, resolve_namespace_type_refs_for_body};

pub use branches::expression_definitely_diverges;
pub(crate) use branches::{
  annotation_impls, constructor_payload_is_proven, impl_tables_match, infer_function_exit_type, infer_if_return_type,
  join_return_types, prove_function_value_exits,
};
pub(super) use branches::{
  bind_pattern_scope, core_let_scope, has_inferred_empty_slot, lexical_recur_inputs, match_branch_types, preprocessed_match_branches,
};
use branches::{
  enum_constructor_type_participation, infer_if_branches, infer_match_return_type, infer_try_return_type, preprocessed_match_bodies,
  unsafe_coerce_targets_host_handle,
};

pub(crate) use calls::infer_return_type_from_compiled_callable;
pub(super) use calls::{expand_literal_call_arguments, extract_literal_list_items};
pub use calls::{
  fixed_call_arguments_are_proven, infer_compiled_definition_implementation_type, infer_static_definition_type,
  infer_static_type_from_expr, resolve_core_nominal_instance_type, special_js_intrinsic_signature,
};
use calls::{
  infer_core_nominal_absence_return_type, infer_definition_value_type, infer_js_ffi_call_return_type, js_host_value_type,
  js_nullish_host_value_type, lookup_definition_value_schema,
};

use expr::{infer_homogeneous_type, infer_preprocessed_function_parameters, infer_preprocessed_function_type};
pub(crate) use expr::{infer_type_from_expr, infer_unhinted_callback_signature};

pub(super) use generics::prepare_generic_call_inputs;
pub(crate) use generics::resolve_generic_return_type;
use generics::{
  case_args_proven_for_return, contract_return_captures_only_inputs, resolve_generic_return_type_parts,
  resolve_generic_return_type_parts_with_where_bounds,
};

pub(super) use nominal::{
  collect_struct_literal_values, infer_struct_value_annotation, non_negative_int_literal, resolve_enum_slot_types,
  resolve_struct_field_type,
};
pub(crate) use nominal::{
  extract_field_name, infer_struct_field_type, resolve_enum_payload_type, resolve_enum_value, resolve_program_value_for_preprocess,
  resolve_struct_field_type_by_index, resolve_struct_value,
};
use nominal::{
  infer_enum_annotation, infer_enum_annotation_with_proto, infer_enum_literal_type, infer_enum_nth_type, infer_enum_params_type,
  infer_struct_get_type, infer_struct_literal_type, infer_struct_nth_type, infer_struct_value_literal_type,
  infer_struct_value_literal_type_with_proto, resolve_enum_value_inner, resolve_struct_value_inner,
};

use procs::infer_proc_call_return_type;
pub(crate) use procs::tuple_literal_index;

pub(crate) use traits::{
  check_impl_associated_types_declaration, check_impl_attachment_coherence, check_trait_associated_types_declaration,
  check_trait_method_signatures, check_trait_requires_declaration, expr_has_complete_impls, is_statically_coherent_nominal_type,
  resolve_type_and_impl_completeness,
};
pub(super) use traits::{checked_method_signature, lowered_trait_method_signature, method_call_signature};
use traits::{
  definition_has_pending_impl_compilation, infer_impl_attachment_type, infer_impl_value, infer_trait_value, infer_typed_method_result,
  is_statically_coherent_nominal_ready, normalize_static_metadata_form, same_static_trait_origin,
};

// ---------------------------------------------------------------------------
// Core resolution
// ---------------------------------------------------------------------------

const ASYNC_INVOCATION_VALUE_TYPE: &str = "calcit.core/$AsyncInvocation";

fn pending_async_value(logical_return: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from(ASYNC_INVOCATION_VALUE_TYPE),
    Arc::new(vec![logical_return]),
  ))
}

pub(crate) fn is_pending_async_value(value: &CalcitTypeAnnotation) -> bool {
  matches!(value, CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == ASYNC_INVOCATION_VALUE_TYPE && args.len() == 1)
}

fn awaited_async_value(value: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  if let Some(result) = async_invocation_result(value.as_ref()) {
    return result;
  }
  let expanded = CalcitTypeAnnotation::expand_schema_alias(&value);
  if let CalcitTypeAnnotation::JsPromise(inner) = expanded.as_ref() {
    return inner.clone();
  }
  calcit::DYNAMIC_TYPE.clone()
}

/// Recover the logical result only at an await or an async function return boundary.
pub(crate) fn async_invocation_result(value: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match value {
    CalcitTypeAnnotation::TypeRef(name, args) if name.as_ref() == ASYNC_INVOCATION_VALUE_TYPE && args.len() == 1 => {
      Some(args[0].clone())
    }
    _ => None,
  }
}

fn definition_marks_async(ns: &str, def: &str) -> bool {
  program::lookup_def_code(ns, def).is_some_and(|code| CalcitTypeAnnotation::function_form_marks_async(&code))
}

fn invocation_return_type(
  signature: &CalcitFnTypeAnnotation,
  logical_return: Arc<CalcitTypeAnnotation>,
  definition_async: bool,
) -> Arc<CalcitTypeAnnotation> {
  if signature.is_async_invocation() || definition_async {
    pending_async_value(logical_return)
  } else {
    logical_return
  }
}

pub(super) fn definition_value_schema(ns: &str, def: &str, schema: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let schema = resolve_namespace_type_refs_for_body(schema, ns);
  if !definition_marks_async(ns, def) {
    return schema;
  }
  match schema.as_ref() {
    CalcitTypeAnnotation::Fn(signature) => Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature.with_async_invocation()))),
    _ => schema,
  }
}

fn mark_async_callable(annotation: Arc<CalcitTypeAnnotation>, is_async: bool) -> Arc<CalcitTypeAnnotation> {
  if !is_async {
    return annotation;
  }
  match annotation.as_ref() {
    CalcitTypeAnnotation::Fn(signature) => Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature.with_async_invocation()))),
    _ => annotation,
  }
}

/// Resolves expression type evidence and normalizes trait references for method inference.
pub(crate) fn resolve_type_value(target: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  match target {
    Calcit::Local(local) => {
      // First check if the local has inline type_info, then fall back to scope_types.
      // An unrefined empty `BufList<Never>` local may have been refined in `scope_types`
      // by a subsequent `&buf-list:push` / `&buf-list:concat` in the same scope.
      if matches!(*local.type_info, CalcitTypeAnnotation::Dynamic) {
        let scoped = scope_types.get(&local.sym).cloned();
        scoped.map(resolve_trait_type_ref)
      } else if matches!(
        local.type_info.as_ref(),
        CalcitTypeAnnotation::BufList(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Never)
      ) && let Some(scoped) = scope_types.get(&local.sym)
        && matches!(
          scoped.as_ref(),
          CalcitTypeAnnotation::BufList(inner) if !matches!(inner.as_ref(), CalcitTypeAnnotation::Never)
        )
      {
        Some(resolve_trait_type_ref(scoped.clone()))
      } else {
        Some(resolve_trait_type_ref(local.type_info.clone()))
      }
    }
    Calcit::Symbol { sym, .. } => scope_types
      .get(sym)
      .cloned()
      .map(resolve_trait_type_ref)
      .or_else(|| infer_type_from_expr(target, scope_types).map(resolve_trait_type_ref)),
    _ => infer_type_from_expr(target, scope_types).map(resolve_trait_type_ref),
  }
}

fn resolve_trait_type_ref(value: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  if let CalcitTypeAnnotation::DynTrait(trait_def) = value.as_ref()
    && trait_def.runtime_id.is_none()
    && trait_def.methods.is_empty()
    && trait_def.requires.is_empty()
    && let Some((ns, def)) = trait_def.definition_ref.as_deref().and_then(|path| path.rsplit_once('/'))
    && let Some(resolved) = lookup_source_backed_trait_def(ns, def)
  {
    return Arc::new(CalcitTypeAnnotation::DynTrait(Arc::new(resolved.with_definition_ref(ns, def))));
  }
  let CalcitTypeAnnotation::TypeRef(name, args) = value.as_ref() else {
    return normalize_variadic_as_list(value);
  };
  if !args.is_empty() {
    return value;
  }
  let Some((ns, def)) = name.rsplit_once('/') else {
    return value;
  };
  // Struct, enum and union declarations are the common named types here and
  // can never be traits. Rule them out from the source heads instead of
  // inferring (and re-parsing) the whole data definition on every lookup.
  if program::lookup_def_code(ns, def).is_some_and(|code| code_declares_data_definition(&code)) {
    return value;
  }
  if let Some(trait_def) = lookup_source_backed_trait_def(ns, def) {
    return Arc::new(CalcitTypeAnnotation::trait_bound(Arc::new(trait_def.with_definition_ref(ns, def))));
  }
  if let Some(resolved) = infer_definition_value_type(ns, def)
    && matches!(resolved.as_ref(), CalcitTypeAnnotation::TraitSet(_))
  {
    return resolved;
  }
  value
}

/// Treat variadic locals as list values when resolving expression types.
///
/// This is distinct from `collect_arg_type_hints_from_body`: that function extracts parameter
/// annotations, while this function only normalizes the inferred type for internal list operations
/// like `&list:count` and `&list:first`.
fn normalize_variadic_as_list(value: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  match value.as_ref() {
    CalcitTypeAnnotation::Variadic(inner) => Arc::new(CalcitTypeAnnotation::List(inner.clone())),
    _ => value,
  }
}
