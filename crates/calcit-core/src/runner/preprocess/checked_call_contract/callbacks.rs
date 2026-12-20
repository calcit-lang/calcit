//! Callback return-type evidence and quantified result instantiation for
//! receiver-specialized checked call contracts.

use std::sync::Arc;

use crate::calcit::{Calcit, CalcitFnTypeAnnotation, CalcitSyntax, CalcitTypeAnnotation};

use super::{
  super::{ScopeTypes, type_inference::resolve_type_value},
  type_var,
};

pub(super) fn callback_return_type(
  callback: &Calcit,
  scope_types: &ScopeTypes,
  inputs: &[Arc<CalcitTypeAnnotation>],
) -> Option<Arc<CalcitTypeAnnotation>> {
  callback_result_evidence(callback, scope_types, inputs, false)
}

/// A mapper's output element: its concrete return, or Dynamic when the callback
/// itself declares an open result. Only an unknown callback keeps the type variable.
pub(super) fn mapper_output_type(
  callback: &Calcit,
  scope_types: &ScopeTypes,
  inputs: &[Arc<CalcitTypeAnnotation>],
  type_var_name: &str,
) -> Arc<CalcitTypeAnnotation> {
  callback_return_type(callback, scope_types, inputs)
    .or_else(|| match resolve_type_value(callback, scope_types)?.as_ref() {
      CalcitTypeAnnotation::Fn(signature) if matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Dynamic) => {
        Some(signature.return_type.clone())
      }
      _ => None,
    })
    .unwrap_or_else(|| type_var(type_var_name))
}

pub(super) fn callback_result_evidence(
  callback: &Calcit,
  scope_types: &ScopeTypes,
  inputs: &[Arc<CalcitTypeAnnotation>],
  preserve_open: bool,
) -> Option<Arc<CalcitTypeAnnotation>> {
  // A generated hint may include the caller's expected output. Join the
  // executable body evidence instead, including explicit Dynamic, so context
  // cannot turn an open branch into an independently proven concrete result.
  let body_result = if preserve_open
    && let Calcit::List(items) = callback
    && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)))
    && let Some(body) = items
      .iter()
      .skip(3)
      .filter(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
      .last()
    && let Some(return_type) = resolve_type_value(body, scope_types)
  {
    Some(return_type)
  } else {
    None
  };
  let embedded_schema = || {
    let Calcit::List(items) = callback else { return None };
    let lexical_generics = crate::calcit::type_annotation::lexical_type_variables_in_forms(items.iter().skip(2));
    items
      .iter()
      .skip(3)
      .find_map(|form| CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form_in_scope(form, &lexical_generics))
  };
  let Some(callback_type) = embedded_schema().or_else(|| resolve_type_value(callback, scope_types)) else {
    return body_result;
  };
  match callback_type.as_ref() {
    CalcitTypeAnnotation::Fn(signature)
      if preserve_open || !matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Dynamic) =>
    {
      instantiate_callback_result_type(
        signature,
        scope_types,
        inputs,
        body_result.unwrap_or_else(|| signature.return_type.clone()),
      )
    }
    _ => body_result,
  }
}

/// A callback's quantified return belongs to its invocation, not to the
/// surrounding collection call. Instantiate it from receiver evidence before
/// exporting the result, and never turn an unresolved binder into Dynamic.
fn instantiate_callback_result_type(
  signature: &CalcitFnTypeAnnotation,
  scope_types: &ScopeTypes,
  inputs: &[Arc<CalcitTypeAnnotation>],
  result: Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if signature.generics.is_empty() {
    return Some(result);
  }
  let mut proof = scope_types
    .call_type_proof(&signature.generics, &signature.arg_types, inputs)
    .with_where_bounds(&signature.where_bounds);
  proof.prepare_inputs(inputs.iter().enumerate().filter_map(|(index, input)| {
    signature
      .expected_arg_type(index)
      .map(|parameter| (input.as_ref(), parameter.as_ref()))
  }));
  for (index, input) in inputs.iter().enumerate() {
    let parameter = signature.expected_arg_type(index)?;
    if !proof.prove(input, parameter).is_proven() {
      return None;
    }
  }
  proof
    .prove_where_bounds(&signature.where_bounds, None)
    .is_proven()
    .then(|| proof.result(&result))
    .flatten()
}
