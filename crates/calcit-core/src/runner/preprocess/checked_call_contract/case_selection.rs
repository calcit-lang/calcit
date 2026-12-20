//! `:cases` overload selection and receiver-driven generic instantiation.

use std::{collections::HashMap, sync::Arc};

use crate::calcit::{self, Calcit, CalcitFnTypeAnnotation, CalcitList, CalcitSyntax, CalcitTypeAnnotation};

use super::{
  super::{ScopeTypes, resolve_namespace_type_refs_for_body},
  is_syntax_member, resolve_concrete_type,
};

fn is_source_function_form(arg: &Calcit) -> bool {
  matches!(
    arg,
    Calcit::List(items)
      if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)))
        || matches!(
          items.first(),
          Some(Calcit::Import(import)) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "fn"
        )
        || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "fn")
  )
}

fn arg_matches_case_slot(actual: &Arc<CalcitTypeAnnotation>, case: &CalcitFnTypeAnnotation, slot: usize, fn_ns: &str) -> bool {
  let Some(expected) = case.arg_types.get(slot) else {
    return false;
  };
  let expected = resolve_namespace_type_refs_for_body(expected.clone(), fn_ns);
  let mut proof =
    crate::calcit::type_annotation::CallTypeProof::new(&case.generics, std::slice::from_ref(&expected), std::slice::from_ref(actual));
  proof.prove(actual.as_ref(), expected.as_ref()).is_proven()
}

fn receiver_matches_case(receiver_type: &CalcitTypeAnnotation, case: &CalcitFnTypeAnnotation, fn_ns: &str) -> bool {
  arg_matches_case_slot(&Arc::new(receiver_type.clone()), case, 0, fn_ns)
}

/// Select the first `:cases` entry whose receiver (arg 0) matches the actual
/// receiver type. Returns `None` when the receiver is unknown, `Dynamic`,
/// `Never`, or no case matches — causing callers to fall back to the outer
/// signature.
pub(crate) fn select_fn_case(
  signature: &CalcitFnTypeAnnotation,
  fn_ns: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitFnTypeAnnotation>> {
  use CalcitTypeAnnotation as T;

  if signature.cases.is_empty() {
    return None;
  }
  let receiver = args.first()?;
  let receiver_type = resolve_concrete_type(receiver, scope_types)?;
  let expanded_receiver = CalcitTypeAnnotation::expand_schema_alias(&receiver_type);
  if matches!(expanded_receiver.as_ref(), T::Dynamic | T::Never) {
    return None;
  }

  // Macro bodies pass SyntaxList (`List Syntax`) to polymorphic core functions
  // with untyped callbacks; keep them on the open fallback path unless a case
  // explicitly specializes on `Syntax`.
  let cases_declare_syntax = signature.cases.iter().any(|case| {
    case
      .arg_types
      .first()
      .is_some_and(|arg| arg.any_component(|t| matches!(t, T::Syntax(_))))
  });
  if fn_ns == calcit::CORE_NS
    && !cases_declare_syntax
    && let T::List(item) = expanded_receiver.as_ref()
    && is_syntax_member(item)
  {
    return None;
  }

  let collect_matches = |candidate: &CalcitTypeAnnotation| -> Vec<Arc<CalcitFnTypeAnnotation>> {
    signature
      .cases
      .iter()
      .filter(|case| receiver_matches_case(candidate, case, fn_ns))
      .cloned()
      .collect()
  };

  let mut matched = collect_matches(expanded_receiver.as_ref());
  if matched.is_empty()
    && let Some(as_list) = expanded_receiver.homogeneous_tuple_as_list()
  {
    matched = collect_matches(as_list.as_ref());
  }

  match matched.len() {
    0 => None,
    1 => Some(matched.remove(0)),
    _ => {
      let has_spread = args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)));
      if !has_spread {
        let arity_matched: Vec<_> = matched
          .iter()
          .filter(|case| case.call_arity().accepts(args.len()))
          .cloned()
          .collect();
        if arity_matched.len() == 1 {
          return Some(arity_matched.into_iter().next().expect("checked single arity match"));
        }
        if !arity_matched.is_empty() {
          matched = arity_matched;
        }
      }
      // Multiple cases match arg 0 (e.g. `&list:sort-by` accepting a `Fn` or `Tag` selector).
      // Disambiguate using arg 1 when available; if arg 1 is Dynamic or ambiguous, fall back.
      let Some(arg1) = args.get(1) else {
        return Some(matched.remove(0));
      };
      let find_fn_arg1_case = |cases: Vec<Arc<CalcitFnTypeAnnotation>>| {
        cases
          .into_iter()
          .find(|case| case.arg_types.get(1).is_some_and(|ty| matches!(ty.as_ref(), T::Fn(_) | T::DynFn)))
      };
      if is_source_function_form(arg1) {
        return find_fn_arg1_case(matched);
      }
      let arg1_type = resolve_concrete_type(arg1, scope_types)?;
      if matches!(arg1_type.as_ref(), T::Dynamic | T::Never) {
        return None;
      }
      let expanded_arg1 = CalcitTypeAnnotation::expand_schema_alias(&arg1_type);
      if matches!(expanded_arg1.as_ref(), T::Fn(_) | T::DynFn) {
        return find_fn_arg1_case(matched);
      }
      matched
        .into_iter()
        .find(|case| arg_matches_case_slot(&expanded_arg1, case, 1, fn_ns))
    }
  }
}

/// Bind a selected `:cases` entry's generics from arg 0 so later arguments
/// (such as inline lambdas) receive concrete contextual parameter types.
pub(crate) fn instantiate_fn_case_expected_types(
  case: &CalcitFnTypeAnnotation,
  fn_ns: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  let receiver = args.first()?;
  let receiver_type = resolve_concrete_type(receiver, scope_types)?;
  let expanded_receiver = CalcitTypeAnnotation::expand_schema_alias(&receiver_type);
  let effective_receiver = if !receiver_matches_case(expanded_receiver.as_ref(), case, fn_ns) {
    expanded_receiver.homogeneous_tuple_as_list().unwrap_or(expanded_receiver)
  } else {
    expanded_receiver
  };
  let expected_receiver = resolve_namespace_type_refs_for_body(case.arg_types.first()?.clone(), fn_ns);
  let mut proof = scope_types.call_type_proof(
    &case.generics,
    std::slice::from_ref(&expected_receiver),
    std::slice::from_ref(&effective_receiver),
  );
  if !proof.prove(effective_receiver.as_ref(), expected_receiver.as_ref()).is_proven() {
    return None;
  }
  let bindings = case
    .generics
    .iter()
    .filter_map(|name| {
      proof
        .result(&CalcitTypeAnnotation::TypeVar(name.clone()))
        .map(|bound| (name.clone(), bound))
    })
    .collect::<HashMap<_, _>>();
  Some(
    case
      .arg_types
      .iter()
      .map(|arg| resolve_namespace_type_refs_for_body(arg.substitute_type_vars(&bindings), fn_ns))
      .collect(),
  )
}
