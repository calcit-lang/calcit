use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{self, Calcit, CalcitList, CalcitTypeAnnotation};

use super::super::{ScopeTypes, resolve_namespace_type_refs_for_body};
use super::*;

// ---------------------------------------------------------------------------
// Generic return type resolution
// ---------------------------------------------------------------------------

/// Given a function's type info and the actual call arguments, resolve a generic return type.
/// If the return type contains TypeVars, match actual arg types against declared arg types
/// to build bindings, then substitute TypeVars in the return type.
/// Unbound generic payloads fall back to Dynamic while preserving the return
/// type's outer structure (for example Option<T> becomes Option<Dynamic>).
pub(crate) fn resolve_generic_return_type<'a>(
  fn_info: &crate::calcit::CalcitFn,
  call_args: impl Iterator<Item = &'a Calcit>,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  resolve_generic_return_type_parts_with_where_bounds(
    fn_info.generics.as_ref(),
    fn_info.where_bounds.as_ref(),
    &fn_info.arg_types,
    fn_info.rest_type.as_ref(),
    &fn_info.return_type,
    call_args,
    scope_types,
  )
}

/// Replace deferred output-only variables in a callback's expected return type
/// with Dynamic so primary input preparation ignores them without discarding
/// constraints from the callback's inputs or non-deferred output slots.
pub(super) fn mask_deferred_callback_return(
  expected: &CalcitTypeAnnotation,
  deferred: &HashSet<Arc<str>>,
) -> Option<CalcitTypeAnnotation> {
  if deferred.is_empty() {
    return None;
  }
  let expected_fn = expected.resolve_to_nonoptional_fn()?;
  let mut input_types = expected_fn.arg_types.clone();
  input_types.extend(expected_fn.rest_type.iter().cloned());
  let input_vars = crate::calcit::type_annotation::free_type_variable_names(&input_types);
  let return_vars = crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&expected_fn.return_type));
  let masked_vars = return_vars
    .into_iter()
    .filter(|name| deferred.contains(name) && !input_vars.contains(name))
    .map(|name| (name, calcit::DYNAMIC_TYPE.clone()))
    .collect::<HashMap<_, _>>();
  if masked_vars.is_empty() {
    return None;
  }
  let mut masked_fn = expected_fn.as_ref().clone();
  masked_fn.return_type = expected_fn.return_type.substitute_free_type_vars(&masked_vars);
  Some(CalcitTypeAnnotation::Fn(Arc::new(masked_fn)))
}

/// Prepare one call proof in two phases: primary evidence (ordinary arguments,
/// callback inputs, and non-deferred callback returns) runs first so separate
/// ordinary arguments fix shared variables; output-only callback returns are
/// prepared only as deferred fallback evidence for variables left unbound.
pub(in super::super) fn prepare_generic_call_inputs<'a>(
  proof: &mut crate::calcit::type_annotation::CallTypeProof,
  generics: &[Arc<str>],
  arg_types: &[Arc<CalcitTypeAnnotation>],
  rest_type: Option<&Arc<CalcitTypeAnnotation>>,
  arguments: impl IntoIterator<Item = (&'a Calcit, &'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation)>,
) {
  let deferred = super::super::output_only_callback_generics(generics, arg_types, rest_type);
  let mut primary: Vec<(&'a CalcitTypeAnnotation, std::borrow::Cow<'a, CalcitTypeAnnotation>)> = Vec::new();
  let mut deferred_inputs: Vec<(&'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation)> = Vec::new();

  for (argument, actual, expected) in arguments {
    if matches!(expected, CalcitTypeAnnotation::Dynamic) || super::super::empty_container_has_no_type_evidence(argument, expected) {
      continue;
    }
    if let Some(masked) = mask_deferred_callback_return(expected, &deferred) {
      primary.push((actual, std::borrow::Cow::Owned(masked)));
      deferred_inputs.push((actual, expected));
    } else {
      primary.push((actual, std::borrow::Cow::Borrowed(expected)));
    }
  }

  proof.prepare_inputs(primary.iter().map(|(actual, expected)| (*actual, expected.as_ref())));
  if !deferred_inputs.is_empty() {
    proof.prepare_deferred_inputs(deferred_inputs);
  }
}

pub(super) fn resolve_generic_return_type_parts<'a>(
  generics: &[Arc<str>],
  arg_types: &[Arc<CalcitTypeAnnotation>],
  rest_type: Option<&Arc<CalcitTypeAnnotation>>,
  return_type: &Arc<CalcitTypeAnnotation>,
  call_args: impl Iterator<Item = &'a Calcit>,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  resolve_generic_return_type_parts_with_where_bounds(generics, &[], arg_types, rest_type, return_type, call_args, scope_types)
}

pub(super) fn resolve_generic_return_type_parts_with_where_bounds<'a>(
  generics: &[Arc<str>],
  where_bounds: &[crate::calcit::CalcitGenericBound],
  arg_types: &[Arc<CalcitTypeAnnotation>],
  rest_type: Option<&Arc<CalcitTypeAnnotation>>,
  return_type: &Arc<CalcitTypeAnnotation>,
  call_args: impl Iterator<Item = &'a Calcit>,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  // Only attempt resolution when there are generics and the return type contains TypeVars
  if generics.is_empty() || !return_type.contains_type_var() {
    return None;
  }

  let call_args = call_args.collect::<Vec<_>>();
  let actual_types = call_args
    .iter()
    .filter_map(|arg| resolve_type_value(arg, scope_types))
    .collect::<Vec<_>>();
  let mut expected_types = arg_types.to_vec();
  expected_types.extend(rest_type.cloned());
  expected_types.push(return_type.clone());
  let mut call_proof = scope_types
    .call_type_proof(generics, &expected_types, &actual_types)
    .with_where_bounds(where_bounds);
  let mut resolved_args = Vec::with_capacity(call_args.len());
  let mut deferred_empty_args = Vec::new();

  // Match fixed and variadic actual arguments against the declared types.
  // Rest-only generic functions otherwise lose their payload type before a
  // typed receiver method has a chance to specialize.
  for (idx, arg) in call_args.into_iter().enumerate() {
    let Some(expected_type) = arg_types.get(idx).or(rest_type) else {
      break;
    };
    if matches!(**expected_type, CalcitTypeAnnotation::Dynamic) {
      continue;
    }
    let actual_type = resolve_type_value(arg, scope_types).or_else(|| match arg {
      Calcit::Local(local)
        if matches!(expected_type.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) =>
      {
        Some(local.type_info.clone())
      }
      _ => None,
    })?;
    let drives_assoc_projection = matches!(
      expected_type.as_ref(),
      CalcitTypeAnnotation::TypeVar(var)
        if arg_types.iter().chain(rest_type).any(|other| {
          other.any_component(|node| {
            matches!(
              node,
              CalcitTypeAnnotation::AssocType(base, _, _)
                if matches!(base.as_ref(), CalcitTypeAnnotation::TypeVar(b) if b == var)
            )
          })
        })
    );
    if !drives_assoc_projection && super::super::empty_container_has_no_type_evidence(arg, expected_type) {
      if actual_type.contains_never() {
        deferred_empty_args.push((actual_type, expected_type));
      }
      continue;
    }
    resolved_args.push((arg, actual_type, expected_type));
  }
  prepare_generic_call_inputs(
    &mut call_proof,
    generics,
    arg_types,
    rest_type,
    resolved_args
      .iter()
      .map(|(arg, actual, expected)| (*arg, actual.as_ref(), expected.as_ref())),
  );
  for (_arg, actual, expected) in &resolved_args {
    if call_proof.prove(actual.as_ref(), expected.as_ref()).is_mismatch() {
      return None;
    }
  }
  // Prove empty containers (`[]`, `{}`, `#{}`) only after non-empty arguments
  // so `Acc` in `foldl xs ([]) f` binds from `f`, while `(distinct ([]))`
  // still retains `Never` instead of widening unbound generics to `Dynamic`.
  for (actual, expected) in &deferred_empty_args {
    if call_proof.prove(actual.as_ref(), expected.as_ref()).is_mismatch() {
      return None;
    }
  }

  Some(call_proof.result_or_open(return_type))
}

/// Export actual caller captures, never unresolved output placeholders.
/// Source-name equality is insufficient: input binders need lexical identities.
pub(super) fn contract_return_captures_only_inputs<'a>(
  returned: &Arc<CalcitTypeAnnotation>,
  arguments: impl Iterator<Item = &'a Calcit>,
  scope: &ScopeTypes,
) -> bool {
  use crate::calcit::type_annotation::{free_type_variable_names, source_type_variable};
  let variables = free_type_variable_names(std::slice::from_ref(returned));
  if variables.is_empty() {
    return true;
  }
  if variables.iter().any(|name| source_type_variable(name) == name.as_ref()) {
    return false;
  }
  let inputs = arguments
    .filter_map(|argument| resolve_type_value(argument, scope))
    .collect::<Vec<_>>();
  let captures = free_type_variable_names(&inputs);
  variables.iter().all(|name| captures.contains(name))
}

/// Before returning a `:cases` entry's narrowed return type in strict mode,
/// verify call arity and that non-receiver concrete parameters are proven
/// (e.g. `dissoc` on a `List` keeps `List T` only for a single proven `Number` index).
pub(super) fn case_args_proven_for_return(
  case: &calcit::CalcitFnTypeAnnotation,
  fn_ns: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> bool {
  let arity = case.call_arity();
  if args.len() < arity.min || arity.max.is_some_and(|max| args.len() > max) {
    return false;
  }
  if !super::super::strict_types_enabled() {
    return true;
  }
  for (idx, arg) in args.iter().enumerate().skip(1) {
    let Some(expected) = case.arg_types.get(idx).or(case.rest_type.as_ref()) else {
      break;
    };
    if matches!(
      expected.as_ref(),
      CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn
    ) || expected.contains_type_var()
    {
      continue;
    }
    let expected = resolve_namespace_type_refs_for_body(expected.clone(), fn_ns);
    let Some(actual) = resolve_type_value(arg, scope_types) else {
      return false;
    };
    if !actual.is_proven_for(expected.as_ref()) {
      return false;
    }
  }
  true
}
