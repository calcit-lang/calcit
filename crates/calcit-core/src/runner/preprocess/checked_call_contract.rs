//! Receiver-specialized contracts shared by checking, inference, rewriting,
//! and lowering for polymorphic collection calls.

use std::{
  cell::{Cell, RefCell},
  collections::HashSet,
  sync::Arc,
};

use crate::{
  calcit::{self, Calcit, CalcitErr, CalcitErrKind, CalcitFn, CalcitList, CalcitSyntax, CalcitTypeAnnotation, NodeLocation},
  call_stack::CallStackList,
};

use super::{
  LocatedWarning, REQUIRE_ASSERTION_PROOF, ScopeTypes, gen_check_warning_code_at, is_nil_bridge_head, should_emit_project_source_lint,
  strict_types_enabled,
  type_checking::{CallTypeCheckInfo, diagnostic_type_string, is_direct_struct_receiver},
  type_inference::{extract_literal_list_items, nil_bridge_result_type, resolve_type_value},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CheckedCallLowering {
  CoreDef(&'static str),
  TypedOptionalAccess,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CheckedCallContract {
  /// Bound checking evidence. Syntax-member collections intentionally keep
  /// this open while still carrying their proven lowering target.
  pub expected_types: Option<Vec<Arc<CalcitTypeAnnotation>>>,
  pub return_type: Arc<CalcitTypeAnnotation>,
  pub lowering: Option<CheckedCallLowering>,
}

fn core_type_ref(name: &str, args: Vec<Arc<CalcitTypeAnnotation>>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from(format!("{}/{name}", calcit::CORE_NS)),
    Arc::new(args),
  ))
}

fn fn_type(args: Vec<Arc<CalcitTypeAnnotation>>, return_type: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::from_function_parts(args, return_type))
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

fn callback_return_type(
  callback: &Calcit,
  scope_types: &ScopeTypes,
  inputs: &[Arc<CalcitTypeAnnotation>],
) -> Option<Arc<CalcitTypeAnnotation>> {
  // Passed by name, the bridge still drops an inferred nil join's absence
  // instead of instantiating its public schema with the join as `T`.
  if is_nil_bridge_head(callback)
    && let [input] = inputs
    && let Some(result) = nil_bridge_result_type(input)
  {
    return Some(result);
  }
  callback_result_evidence(callback, scope_types, inputs, false)
}

/// A mapper's output element: its concrete return, or Dynamic when the callback
/// itself declares an open result. Only an unknown callback keeps the type variable.
fn mapper_output_type(
  callback: &Calcit,
  scope_types: &ScopeTypes,
  inputs: &[Arc<CalcitTypeAnnotation>],
  type_var: &str,
) -> Arc<CalcitTypeAnnotation> {
  callback_return_type(callback, scope_types, inputs)
    .or_else(|| match resolve_type_value(callback, scope_types)?.as_ref() {
      CalcitTypeAnnotation::Fn(signature) if matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Dynamic) => {
        Some(signature.return_type.clone())
      }
      _ => None,
    })
    .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(type_var))))
}

fn callback_result_evidence(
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
    && matches!(items.first(), Some(Calcit::Syntax(crate::calcit::CalcitSyntax::Defn, _)))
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
  signature: &crate::calcit::CalcitFnTypeAnnotation,
  scope_types: &ScopeTypes,
  inputs: &[Arc<CalcitTypeAnnotation>],
  result: Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if signature.generics.is_empty() {
    return Some(result);
  }
  let mut proof = scope_types.call_type_proof(&signature.generics, &signature.arg_types, inputs);
  proof.prepare_inputs(inputs.iter().enumerate().filter_map(|(index, input)| {
    signature
      .arg_types
      .get(index)
      .or(signature.rest_type.as_ref())
      .map(|parameter| (input.as_ref(), parameter.as_ref()))
  }));
  for (index, input) in inputs.iter().enumerate() {
    let parameter = signature.arg_types.get(index).or(signature.rest_type.as_ref())?;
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

fn core_result_type_args(type_value: &CalcitTypeAnnotation) -> Option<&[Arc<CalcitTypeAnnotation>]> {
  match type_value {
    CalcitTypeAnnotation::TypeRef(name, args)
      if matches!(
        name.trim_start_matches('\'').trim_start_matches(':'),
        "Result" | "calcit.core/Result"
      ) && args.len() == 2 =>
    {
      Some(args.as_ref())
    }
    CalcitTypeAnnotation::Enum(enum_def, args)
      if enum_def.definition_ref().is_some_and(|name| name.as_ref() == "calcit.core/Result") && args.len() == 2 =>
    {
      Some(args.as_ref())
    }
    _ => None,
  }
}

pub(crate) fn checked_call_contract_arity(fn_ns: &str, fn_def: &str) -> Option<usize> {
  if fn_ns != calcit::CORE_NS {
    return None;
  }
  match fn_def {
    "first" | "last" | "pairs-map" => Some(1),
    "nth" => Some(2),
    "any?" | "each" | "every?" | "get" | "filter" | "map" | "map-indexed" | "map-list-kv" | "result:map" => Some(2),
    "assoc-in" | "option:fold" | "update" | "update-in" | "zip-with" => Some(3),
    _ => None,
  }
}

/// The member type of a `zip-with` input, and its length when it is a
/// homogeneous tuple (directly or through a named alias).
fn zip_with_input(type_value: &Arc<CalcitTypeAnnotation>) -> Option<(Arc<CalcitTypeAnnotation>, Option<usize>)> {
  use CalcitTypeAnnotation as T;
  let expanded = CalcitTypeAnnotation::expand_schema_alias(type_value);
  match expanded.as_ref() {
    T::List(item) if !is_syntax_member(item) => Some((item.clone(), None)),
    T::Tuple(slots) => T::homogeneous_tuple_item(slots).map(|item| (item.clone(), Some(slots.len()))),
    _ => None,
  }
}

/// `zip-with xs ys f` combines positions with `A, B -> U`. Two homogeneous
/// tuples of the same length keep that length; anything else gives `List U`.
fn zip_with_contract(left_type: Arc<CalcitTypeAnnotation>, args: &CalcitList, scope_types: &ScopeTypes) -> Option<CheckedCallContract> {
  use CalcitTypeAnnotation as T;
  let right_type = resolve_type_value(args.get(1)?, scope_types).map(resolve_bound_type_slot_chain)?;
  let (left_item, left_len) = zip_with_input(&left_type)?;
  let (right_item, right_len) = zip_with_input(&right_type)?;
  let inputs = [left_item.clone(), right_item.clone()];
  let output_type = mapper_output_type(args.get(2)?, scope_types, &inputs, "ZipOutput");
  let return_type = match (left_len, right_len) {
    (Some(left), Some(right)) if left == right => Arc::new(T::Tuple(Arc::new(vec![output_type.clone(); left]))),
    _ => Arc::new(T::List(output_type.clone())),
  };
  Some(CheckedCallContract {
    expected_types: Some(vec![
      Arc::new(T::List(left_item.clone())),
      Arc::new(T::List(right_item.clone())),
      fn_type(vec![left_item, right_item], output_type),
    ]),
    return_type,
    lowering: None,
  })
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

fn is_source_function_form(arg: &Calcit) -> bool {
  matches!(
    arg,
    Calcit::List(items)
      if matches!(items.first(), Some(Calcit::Syntax(calcit::CalcitSyntax::Defn, _)))
        || matches!(
          items.first(),
          Some(Calcit::Import(import)) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "fn"
        )
        || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "fn")
  )
}

fn receiver_matches_case(receiver_type: &CalcitTypeAnnotation, case: &calcit::CalcitFnTypeAnnotation, fn_ns: &str) -> bool {
  let Some(expected_receiver) = case.arg_types.first() else {
    return false;
  };
  let expected_receiver = super::resolve_namespace_type_refs_for_body(expected_receiver.clone(), fn_ns);
  let actual_arc = Arc::new(receiver_type.clone());
  let mut proof = crate::calcit::type_annotation::CallTypeProof::new(
    &case.generics,
    std::slice::from_ref(&expected_receiver),
    std::slice::from_ref(&actual_arc),
  );
  proof.prove(receiver_type, expected_receiver.as_ref()).is_proven()
}

/// Select the first `:cases` entry whose receiver (arg 0) matches the actual
/// receiver type. Returns `None` when the receiver is unknown, `Dynamic`,
/// `Never`, or no case matches — causing callers to fall back to the outer
/// signature.
pub(crate) fn select_fn_case(
  signature: &calcit::CalcitFnTypeAnnotation,
  fn_ns: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<calcit::CalcitFnTypeAnnotation>> {
  use CalcitTypeAnnotation as T;

  if signature.cases.is_empty() {
    return None;
  }
  let receiver = args.first()?;
  let receiver_type = resolve_type_value(receiver, scope_types).map(resolve_bound_type_slot_chain)?;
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

  let collect_matches = |candidate: &CalcitTypeAnnotation| -> Vec<Arc<calcit::CalcitFnTypeAnnotation>> {
    signature
      .cases
      .iter()
      .filter(|case| receiver_matches_case(candidate, case, fn_ns))
      .cloned()
      .collect()
  };

  let mut matched = collect_matches(expanded_receiver.as_ref());
  if matched.is_empty()
    && let T::Tuple(slots) = expanded_receiver.as_ref()
    && let Some(item) = T::homogeneous_tuple_item(slots)
  {
    matched = collect_matches(&T::List(item.clone()));
  }

  match matched.len() {
    0 => None,
    1 => Some(matched.remove(0)),
    _ => {
      let has_spread = args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)));
      if !has_spread {
        let arity_matched: Vec<_> = matched
          .iter()
          .filter(|case| {
            let arity = case.call_arity();
            args.len() >= arity.min && arity.max.is_none_or(|max| args.len() <= max)
          })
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
      if is_source_function_form(arg1) {
        return matched
          .into_iter()
          .find(|case| case.arg_types.get(1).is_some_and(|ty| matches!(ty.as_ref(), T::Fn(_) | T::DynFn)));
      }
      let arg1_type = resolve_type_value(arg1, scope_types).map(resolve_bound_type_slot_chain)?;
      if matches!(arg1_type.as_ref(), T::Dynamic | T::Never) {
        return None;
      }
      let expanded_arg1 = CalcitTypeAnnotation::expand_schema_alias(&arg1_type);
      if matches!(expanded_arg1.as_ref(), T::Fn(_) | T::DynFn) {
        return matched
          .into_iter()
          .find(|case| case.arg_types.get(1).is_some_and(|ty| matches!(ty.as_ref(), T::Fn(_) | T::DynFn)));
      }
      matched.into_iter().find(|case| {
        let Some(expected_arg1) = case.arg_types.get(1) else {
          return false;
        };
        let expected_arg1 = super::resolve_namespace_type_refs_for_body(expected_arg1.clone(), fn_ns);
        let mut proof = crate::calcit::type_annotation::CallTypeProof::new(
          &case.generics,
          std::slice::from_ref(&expected_arg1),
          std::slice::from_ref(&expanded_arg1),
        );
        proof.prove(expanded_arg1.as_ref(), expected_arg1.as_ref()).is_proven()
      })
    }
  }
}

/// Bind a selected `:cases` entry's generics from arg 0 so later arguments
/// (such as inline lambdas) receive concrete contextual parameter types.
pub(crate) fn instantiate_fn_case_expected_types(
  case: &calcit::CalcitFnTypeAnnotation,
  fn_ns: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  use CalcitTypeAnnotation as T;

  let receiver = args.first()?;
  let receiver_type = resolve_type_value(receiver, scope_types).map(resolve_bound_type_slot_chain)?;
  let expanded_receiver = CalcitTypeAnnotation::expand_schema_alias(&receiver_type);
  let effective_receiver = match expanded_receiver.as_ref() {
    T::Tuple(slots)
      if !receiver_matches_case(expanded_receiver.as_ref(), case, fn_ns) && T::homogeneous_tuple_item(slots).is_some() =>
    {
      Arc::new(T::List(T::homogeneous_tuple_item(slots).unwrap().clone()))
    }
    _ => expanded_receiver,
  };
  let expected_receiver = super::resolve_namespace_type_refs_for_body(case.arg_types.first()?.clone(), fn_ns);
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
    .collect::<std::collections::HashMap<_, _>>();
  Some(
    case
      .arg_types
      .iter()
      .map(|arg| super::resolve_namespace_type_refs_for_body(arg.substitute_type_vars(&bindings), fn_ns))
      .collect(),
  )
}

/// A non-empty write retains every proven Map prefix above an open payload.
/// This proves only the result shape on success: unknown descendants still
/// use the public walker and retain its runtime checks and failure behavior.
fn open_map_write_preserves_receiver(receiver_type: &Arc<CalcitTypeAnnotation>, path_arg: &Calcit, scope_types: &ScopeTypes) -> bool {
  use CalcitTypeAnnotation as T;
  let Some(path) = extract_literal_list_items(path_arg) else {
    return false;
  };
  if path.is_empty() || !matches!(receiver_type.as_ref(), T::Map(_, _)) {
    return false;
  }
  let mut current = receiver_type.clone();
  for key in path {
    match current.as_ref() {
      T::Map(expected_key, member) => {
        let Some(actual_key) = resolve_type_value(key, scope_types) else {
          return false;
        };
        if !actual_key.is_proven_for(expected_key) {
          return false;
        }
        current = member.clone();
      }
      T::Dynamic => return true,
      _ => return false,
    }
  }
  matches!(current.as_ref(), T::Dynamic)
}

/// Resolve one concrete collection contract from the receiver and current call
/// scope. Returning `None` keeps Dynamic/open receivers on the compatibility
/// path and never authorizes static lowering.
pub(crate) fn resolve_checked_call_contract(
  fn_ns: &str,
  fn_def: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<CheckedCallContract> {
  let mut contract = resolve_checked_call_contract_inner(fn_ns, fn_def, args, scope_types)?;
  // The contract rebuilds callback slots from their parts; keep the declared
  // `:features` (such as `:pass`) on them (#2726).
  if contract.expected_types.is_some()
    && let Some(declared) = crate::program::lookup_def_schema(fn_ns, fn_def).resolve_to_fn()
    && let Some(expected) = contract.expected_types.take()
  {
    contract.expected_types = Some(super::type_checking::carry_callback_slot_features(&declared.arg_types, expected));
  }
  Some(contract)
}

fn resolve_checked_call_contract_inner(
  fn_ns: &str,
  fn_def: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<CheckedCallContract> {
  use CalcitTypeAnnotation as T;

  let required_arity = checked_call_contract_arity(fn_ns, fn_def)?;
  if args.len() != required_arity {
    return None;
  }

  let receiver_type = resolve_type_value(args.first()?, scope_types)
    .map(resolve_bound_type_slot_chain)
    .or_else(|| {
      if fn_def != "option:fold" {
        return None;
      }
      let Calcit::List(items) = args.first()? else { return None };
      // The lowered `Option :some payload` keeps the payload after the enum
      // reference and tag; the not-yet-lowered call carries it right after the tag.
      let is_option_import = |item: Option<&Calcit>| {
        matches!(item, Some(Calcit::Import(import)) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "Option")
      };
      let is_some_tag = |item: Option<&Calcit>| matches!(item, Some(Calcit::Tag(variant)) if variant.ref_str() == "some");
      let payload_index = if matches!(items.first(), Some(Calcit::Proc(calcit::CalcitProc::NativeNamedEnumNew)))
        && is_option_import(items.get(1))
        && is_some_tag(items.get(2))
      {
        3
      } else if (is_option_import(items.first()) || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "Option"))
        && is_some_tag(items.get(1))
      {
        2
      } else {
        return None;
      };
      let payload = resolve_type_value(items.get(payload_index)?, scope_types)?;
      Some(core_type_ref("Option", vec![payload]))
    })?;
  if fn_def == "zip-with" {
    return zip_with_contract(receiver_type, args, scope_types);
  }
  // Collection operations see a homogeneous tuple as `List T`. A heterogeneous
  // tuple has no element type, so the receiver must be a List it cannot prove.
  // A named tuple alias reads like its inline tuple. Indexed reads
  // (`get` / `first` / `last` / `nth`) on a List / Map / String alias also
  // see the expanded receiver, so their checked contract agrees with the
  // lowering in `try_expand_typed_optional_access_call`, which expands it too.
  // Nominal Enum / Struct names keep their own contract.
  let receiver_type = match receiver_type.as_ref() {
    T::Tuple(_) => receiver_type,
    _ => match CalcitTypeAnnotation::expand_schema_alias(&receiver_type) {
      expanded if matches!(expanded.as_ref(), T::Tuple(_)) && fn_def != "nth" => expanded,
      expanded
        if matches!(expanded.as_ref(), T::List(_) | T::Map(_, _) | T::String)
          && matches!(fn_def, "get" | "first" | "last" | "nth" | "pairs-map") =>
      {
        expanded
      }
      _ => receiver_type,
    },
  };
  // `map` / `map-indexed` keep the length of a homogeneous tuple: every slot
  // gets the callback's output type (F3).
  let mut homogeneous_tuple_len = None;
  let receiver_type = match receiver_type.as_ref() {
    T::Tuple(slots) if fn_def != "nth" => match T::homogeneous_tuple_item(slots) {
      Some(item) => {
        homogeneous_tuple_len = Some(slots.len());
        Arc::new(T::List(item.clone()))
      }
      None => {
        // A heterogeneous Tuple of valid pairs (e.g. mixed 2-tuples or Lists)
        // remains a valid runtime List of pairs producing an open Map.
        if fn_def == "pairs-map" && slots.iter().all(|slot| pairs_map_element_error(slot).is_none()) {
          return Some(CheckedCallContract {
            expected_types: Some(vec![receiver_type.clone()]),
            return_type: Arc::new(T::Map(crate::calcit::DYNAMIC_TYPE.clone(), crate::calcit::DYNAMIC_TYPE.clone())),
            lowering: None,
          });
        }
        let mut expected_types = vec![Arc::new(T::List(calcit::DYNAMIC_TYPE.clone()))];
        expected_types.resize(required_arity, calcit::DYNAMIC_TYPE.clone());
        return Some(CheckedCallContract {
          expected_types: Some(expected_types),
          return_type: calcit::DYNAMIC_TYPE.clone(),
          lowering: None,
        });
      }
    },
    _ => receiver_type,
  };
  if matches!(fn_def, "assoc-in" | "update-in") {
    let path_arg = args.get(1)?;
    let path = extract_literal_list_items(path_arg)?;
    let path_type = resolve_type_value(path_arg, scope_types).unwrap_or_else(|| Arc::new(T::List(calcit::DYNAMIC_TYPE.clone())));
    if open_map_write_preserves_receiver(&receiver_type, path_arg, scope_types) {
      let value_type = if fn_def == "assoc-in" {
        calcit::DYNAMIC_TYPE.clone()
      } else {
        fn_type(
          vec![core_type_ref("Option", vec![calcit::DYNAMIC_TYPE.clone()])],
          mapper_output_type(
            args.get(2)?,
            scope_types,
            &[core_type_ref("Option", vec![calcit::DYNAMIC_TYPE.clone()])],
            "UpdateInOutput",
          ),
        )
      };
      return Some(CheckedCallContract {
        expected_types: Some(vec![receiver_type.clone(), path_type, value_type]),
        return_type: receiver_type,
        lowering: None,
      });
    }
    if fn_def == "assoc-in" {
      return None;
    }
    // An empty literal path passes the receiver itself. Its updater may
    // change the result family without claiming a relationship to open data.
    if path.is_empty() {
      let output_type = mapper_output_type(
        args.get(2)?,
        scope_types,
        &[core_type_ref("Option", vec![receiver_type.clone()])],
        "UpdateInOutput",
      );
      return Some(CheckedCallContract {
        expected_types: Some(vec![
          receiver_type.clone(),
          path_type,
          fn_type(vec![core_type_ref("Option", vec![receiver_type])], output_type.clone()),
        ]),
        return_type: output_type,
        lowering: None,
      });
    }
    // Reuse the same bounded Map/List-path proof as reconstruction. Struct
    // boundaries, unknown paths, and open/mixed containers keep the public contract.
    let mut leaf_type = CalcitTypeAnnotation::expand_schema_alias(&receiver_type);
    let mut seen_map = false;
    let mut map_before_list = false;
    for key in &path {
      match leaf_type.as_ref() {
        T::Map(key_ty, member) => {
          seen_map = true;
          let expanded_key = CalcitTypeAnnotation::expand_schema_alias(key_ty);
          if !matches!(expanded_key.as_ref(), T::Dynamic | T::TypeVar(_)) {
            let segment_ty = resolve_type_value(key, scope_types)?;
            if !segment_ty.is_proven_for(key_ty) {
              return None;
            }
          }
          leaf_type = CalcitTypeAnnotation::expand_schema_alias(member);
        }
        T::List(member) => {
          if seen_map {
            map_before_list = true;
          }
          let segment_ty = resolve_type_value(key, scope_types)?;
          if !segment_ty.is_proven_for(&T::Number) {
            return None;
          }
          leaf_type = CalcitTypeAnnotation::expand_schema_alias(member);
        }
        _ => return None,
      }
    }
    if matches!(leaf_type.as_ref(), T::Dynamic | T::DynFn) {
      return None;
    }
    // Missing Map keys ahead of a List hop construct nested Maps instead of Lists.
    let return_type = if map_before_list {
      calcit::DYNAMIC_TYPE.clone()
    } else {
      receiver_type.clone()
    };
    return Some(CheckedCallContract {
      expected_types: Some(vec![
        receiver_type,
        path_type,
        fn_type(vec![core_type_ref("Option", vec![leaf_type.clone()])], leaf_type),
      ]),
      return_type,
      lowering: None,
    });
  }
  if fn_def == "result:map" {
    let type_args = core_result_type_args(receiver_type.as_ref())?;
    let input_type = type_args[0].clone();
    let error_type = type_args[1].clone();
    let output_type = callback_return_type(args.get(1)?, scope_types, std::slice::from_ref(&input_type))
      .unwrap_or_else(|| Arc::new(T::TypeVar(Arc::from("ResultMapOutput"))));
    return Some(CheckedCallContract {
      expected_types: Some(vec![receiver_type.clone(), fn_type(vec![input_type], output_type.clone())]),
      return_type: core_type_ref("Result", vec![output_type, error_type]),
      lowering: None,
    });
  }
  match (fn_def, receiver_type.as_ref()) {
    ("pairs-map", T::List(pair)) => {
      let pair = CalcitTypeAnnotation::expand_value_type_aliases(pair);
      let (key, val) = match pair.as_ref() {
        T::Tuple(items) if items.len() == 2 => (items[0].clone(), items[1].clone()),
        T::List(member) => (member.clone(), member.clone()),
        _ => return None,
      };
      if is_syntax_member(&key) || is_syntax_member(&val) {
        return None;
      }
      // The implementation checks every pair's length before reading it.
      // Homogeneous list members and 2-tuples prove their positions; other lists
      // retain Dynamic instead of inventing independent key/value variables.
      Some(CheckedCallContract {
        expected_types: Some(vec![receiver_type.clone()]),
        return_type: Arc::new(T::Map(key, val)),
        lowering: None,
      })
    }
    ("first" | "last" | "nth", value) => {
      let member_type = match value {
        T::List(item_type) => item_type.clone(),
        T::String => Arc::new(T::String),
        T::EnumValue(_) | T::AnonymousEnum => crate::calcit::DYNAMIC_TYPE.clone(),
        value if value.resolve_to_enum().is_some() => crate::calcit::DYNAMIC_TYPE.clone(),
        _ => return None,
      };
      Some(CheckedCallContract {
        expected_types: Some(if fn_def == "nth" {
          vec![receiver_type.clone(), Arc::new(T::Number)]
        } else {
          vec![receiver_type.clone()]
        }),
        return_type: core_type_ref("Option", vec![member_type]),
        lowering: Some(CheckedCallLowering::TypedOptionalAccess),
      })
    }
    ("any?" | "every?", T::List(item_type) | T::Set(item_type)) => {
      let callback_type = if is_syntax_member(item_type) {
        Arc::new(T::DynFn)
      } else {
        fn_type(vec![item_type.clone()], Arc::new(T::Bool))
      };
      Some(CheckedCallContract {
        expected_types: Some(vec![receiver_type.clone(), callback_type]),
        return_type: Arc::new(T::Bool),
        lowering: None,
      })
    }
    ("any?" | "every?", T::Map(key_type, value_type)) => Some(CheckedCallContract {
      expected_types: Some(vec![
        receiver_type.clone(),
        fn_type(
          vec![Arc::new(T::Tuple(Arc::new(vec![key_type.clone(), value_type.clone()])))],
          Arc::new(T::Bool),
        ),
      ]),
      return_type: Arc::new(T::Bool),
      lowering: None,
    }),
    ("each", T::List(item_type) | T::Set(item_type)) => {
      let callback_type = if is_syntax_member(item_type) {
        Arc::new(T::DynFn)
      } else {
        fn_type(vec![item_type.clone()], crate::calcit::DYNAMIC_TYPE.clone())
      };
      Some(CheckedCallContract {
        expected_types: Some(vec![receiver_type.clone(), callback_type]),
        return_type: Arc::new(T::Unit),
        lowering: None,
      })
    }
    ("each", T::Map(key_type, value_type)) => Some(CheckedCallContract {
      expected_types: Some(vec![
        receiver_type.clone(),
        fn_type(
          vec![Arc::new(T::Tuple(Arc::new(vec![key_type.clone(), value_type.clone()])))],
          crate::calcit::DYNAMIC_TYPE.clone(),
        ),
      ]),
      return_type: Arc::new(T::Unit),
      lowering: None,
    }),
    ("option:fold", T::TypeRef(_, type_args) | T::Enum(_, type_args))
      if receiver_type.is_option_type()
        || matches!(receiver_type.as_ref(), T::Enum(definition, args)
          if args.len() == 1 && definition.definition_ref().is_some_and(|name| name.as_ref() == "calcit.core/Option")) =>
    {
      let input_type = type_args.first()?.clone();
      let absent_type = callback_result_evidence(args.get(1)?, scope_types, &[], true);
      let present_type = callback_result_evidence(args.get(2)?, scope_types, std::slice::from_ref(&input_type), true);
      let output_type = match (absent_type, present_type) {
        (Some(absent), Some(present)) => super::type_inference::join_return_types(absent.clone(), present).unwrap_or(absent),
        // A partial result is a lower constraint, not the other callback's
        // declaration. Wait for both independently inferred outputs before
        // checking a shared result, including in compatibility mode.
        _ => Arc::new(T::TypeVar(Arc::from("OptionFoldOutput"))),
      };
      Some(CheckedCallContract {
        expected_types: Some(vec![
          receiver_type.clone(),
          fn_type(vec![], output_type.clone()),
          fn_type(vec![input_type], output_type.clone()),
        ]),
        return_type: output_type,
        lowering: None,
      })
    }
    ("get", T::Map(key_type, value_type)) => Some(CheckedCallContract {
      expected_types: Some(vec![
        receiver_type.clone(),
        // An empty map accepts any lookup key and still returns no payload.
        // This widens the input contract, not the receiver's member evidence.
        if matches!(key_type.as_ref(), T::Never) {
          crate::calcit::DYNAMIC_TYPE.clone()
        } else {
          key_type.clone()
        },
      ]),
      return_type: core_type_ref("Option", vec![value_type.clone()]),
      lowering: Some(CheckedCallLowering::TypedOptionalAccess),
    }),
    ("get", T::List(item_type)) => Some(CheckedCallContract {
      expected_types: Some(vec![receiver_type.clone(), Arc::new(T::Number)]),
      return_type: core_type_ref("Option", vec![item_type.clone()]),
      lowering: Some(CheckedCallLowering::TypedOptionalAccess),
    }),
    ("get", T::String) => Some(CheckedCallContract {
      expected_types: Some(vec![receiver_type.clone(), Arc::new(T::Number)]),
      return_type: core_type_ref("Option", vec![Arc::new(T::String)]),
      lowering: Some(CheckedCallLowering::TypedOptionalAccess),
    }),
    ("get", value) if matches!(value, T::EnumValue(_) | T::AnonymousEnum) || value.resolve_to_enum().is_some() => {
      Some(CheckedCallContract {
        expected_types: Some(vec![receiver_type, Arc::new(T::Number)]),
        return_type: core_type_ref("Option", vec![crate::calcit::DYNAMIC_TYPE.clone()]),
        lowering: Some(CheckedCallLowering::TypedOptionalAccess),
      })
    }
    ("update", T::List(item_type)) => Some(CheckedCallContract {
      expected_types: Some(vec![
        receiver_type.clone(),
        Arc::new(T::Number),
        fn_type(vec![item_type.clone()], item_type.clone()),
      ]),
      return_type: receiver_type,
      lowering: None,
    }),
    ("update", T::Map(key_type, value_type)) => Some(CheckedCallContract {
      expected_types: Some(vec![
        receiver_type.clone(),
        key_type.clone(),
        fn_type(vec![value_type.clone()], value_type.clone()),
      ]),
      return_type: receiver_type,
      lowering: None,
    }),
    // A known Struct field gives the updater its declared type, so the
    // callback is checked as `Field -> Field` like a Map value (#2647).
    ("update", receiver) if super::type_checking::is_direct_struct_receiver(receiver) => {
      let field = match args.get(1)? {
        Calcit::Tag(tag) => tag.ref_str(),
        _ => return None,
      };
      let field_type = super::type_inference::resolve_struct_field_type(receiver, field)?;
      // A field typed by the Struct's own parameter stays on the existing
      // check; a callback must not get to choose that parameter.
      if field_type.contains_type_var() {
        return None;
      }
      Some(CheckedCallContract {
        expected_types: Some(vec![
          receiver_type.clone(),
          Arc::new(T::Tag),
          fn_type(vec![field_type.clone()], field_type),
        ]),
        return_type: receiver_type,
        lowering: None,
      })
    }
    ("filter", T::List(item_type)) | ("filter", T::Set(item_type)) if !is_syntax_member(item_type) => {
      let target = if matches!(receiver_type.as_ref(), T::List(_)) {
        "&list:filter"
      } else {
        "&set:filter"
      };
      Some(CheckedCallContract {
        expected_types: Some(vec![receiver_type.clone(), fn_type(vec![item_type.clone()], Arc::new(T::Bool))]),
        return_type: receiver_type,
        lowering: Some(CheckedCallLowering::CoreDef(target)),
      })
    }
    ("filter", T::Map(key_type, value_type)) => Some(CheckedCallContract {
      expected_types: Some(vec![
        receiver_type.clone(),
        fn_type(
          vec![Arc::new(T::Tuple(Arc::new(vec![key_type.clone(), value_type.clone()])))],
          Arc::new(T::Bool),
        ),
      ]),
      return_type: receiver_type,
      lowering: Some(CheckedCallLowering::CoreDef("&map:filter")),
    }),
    ("map", T::List(item_type)) | ("map", T::Set(item_type)) if !is_syntax_member(item_type) => {
      let output_type = mapper_output_type(args.get(1)?, scope_types, std::slice::from_ref(item_type), "MapOutput");
      let (return_type, target) = if let Some(len) = homogeneous_tuple_len {
        (Arc::new(T::Tuple(Arc::new(vec![output_type.clone(); len]))), "&list:map")
      } else if matches!(receiver_type.as_ref(), T::List(_)) {
        (Arc::new(T::List(output_type.clone())), "&list:map")
      } else {
        (Arc::new(T::Set(output_type.clone())), "&set:map")
      };
      Some(CheckedCallContract {
        expected_types: Some(vec![receiver_type.clone(), fn_type(vec![item_type.clone()], output_type)]),
        return_type,
        lowering: Some(CheckedCallLowering::CoreDef(target)),
      })
    }
    ("map-indexed", T::List(item_type)) if !is_syntax_member(item_type) => {
      let output_type = mapper_output_type(
        args.get(1)?,
        scope_types,
        &[Arc::new(T::Number), item_type.clone()],
        "MapIndexedOutput",
      );
      Some(CheckedCallContract {
        expected_types: Some(vec![
          receiver_type.clone(),
          fn_type(vec![Arc::new(T::Number), item_type.clone()], output_type.clone()),
        ]),
        return_type: match homogeneous_tuple_len {
          Some(len) => Arc::new(T::Tuple(Arc::new(vec![output_type; len]))),
          None => Arc::new(T::List(output_type)),
        },
        lowering: None,
      })
    }
    ("map", T::Map(key_type, value_type)) => {
      // Entries arrive as `Tuple K V` and the callback returns `Tuple K2 V2` (#2561).
      let pair_type = Arc::new(T::Tuple(Arc::new(vec![key_type.clone(), value_type.clone()])));
      let callback = args.get(1)?;
      let open_output = Arc::new(T::Tuple(Arc::new(vec![
        Arc::new(T::TypeVar(Arc::from("K2"))),
        Arc::new(T::TypeVar(Arc::from("V2"))),
      ])));
      let output_type = mapper_output_type(callback, scope_types, std::slice::from_ref(&pair_type), "MapOutput");
      let output_type = match output_type.as_ref() {
        T::Tuple(slots) if slots.len() == 2 => output_type,
        _ => super::type_checking::callback_tail_tuple(callback, &open_output, scope_types).unwrap_or(open_output),
      };
      let return_type = match output_type.as_ref() {
        T::Tuple(slots) if slots.len() == 2 && !output_type.contains_type_var() => Arc::new(T::Map(slots[0].clone(), slots[1].clone())),
        _ => Arc::new(T::Map(crate::calcit::DYNAMIC_TYPE.clone(), crate::calcit::DYNAMIC_TYPE.clone())),
      };
      Some(CheckedCallContract {
        expected_types: Some(vec![receiver_type, fn_type(vec![pair_type], output_type)]),
        return_type,
        lowering: Some(CheckedCallLowering::CoreDef("&map:map")),
      })
    }
    ("map-list-kv", T::Map(key_type, value_type)) => {
      let output_type = mapper_output_type(args.get(1)?, scope_types, &[key_type.clone(), value_type.clone()], "MapListOutput");
      Some(CheckedCallContract {
        expected_types: Some(vec![
          receiver_type.clone(),
          fn_type(vec![key_type.clone(), value_type.clone()], output_type.clone()),
        ]),
        return_type: Arc::new(T::List(output_type)),
        lowering: None,
      })
    }
    ("filter", T::List(item_type)) | ("filter", T::Set(item_type)) if is_syntax_member(item_type) => {
      let target = if matches!(receiver_type.as_ref(), T::List(_)) {
        "&list:filter"
      } else {
        "&set:filter"
      };
      Some(CheckedCallContract {
        expected_types: None,
        return_type: receiver_type,
        lowering: Some(CheckedCallLowering::CoreDef(target)),
      })
    }
    ("map", T::List(item_type)) | ("map", T::Set(item_type)) if is_syntax_member(item_type) => {
      let output_type = Arc::new(T::TypeVar(Arc::from("MapOutput")));
      let (return_type, target) = if matches!(receiver_type.as_ref(), T::List(_)) {
        (Arc::new(T::List(output_type)), "&list:map")
      } else {
        (Arc::new(T::Set(output_type)), "&set:map")
      };
      Some(CheckedCallContract {
        expected_types: None,
        return_type,
        lowering: Some(CheckedCallLowering::CoreDef(target)),
      })
    }
    _ => None,
  }
}

/// Returns an error description when an element type cannot produce a 2-element
/// `List` or `Tuple` at runtime. Plain `List<T>` and open `Dynamic`/`Never`
/// remain valid so unknown-length data keeps its per-item runtime check.
fn pairs_map_element_error(element_type: &Arc<CalcitTypeAnnotation>) -> Option<String> {
  use CalcitTypeAnnotation as T;
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(element_type);
  if is_syntax_member(expanded.as_ref()) {
    return None;
  }
  match expanded.as_ref() {
    T::Tuple(items) if items.len() == 2 => None,
    T::Tuple(items) => Some(format!(
      "expects 2-element List or Tuple pair elements, but got fixed `{}` (length {})",
      expanded.to_brief_string(),
      items.len()
    )),
    T::List(_) | T::Dynamic | T::Never | T::TypeVar(_) | T::TypeSlot(_) => None,
    T::TypeRef(..) => {
      if let Some(union_def) = expanded.resolve_to_union() {
        let Ok(members) = union_def.checked_members() else {
          return None;
        };
        if !members.is_empty() && members.iter().all(|member| pairs_map_element_error(&member.annotation).is_some()) {
          return Some(format!(
            "expects 2-element List or Tuple pair elements, but got `{}`",
            expanded.to_brief_string()
          ));
        }
        None
      } else if expanded.resolve_to_struct().is_some() || expanded.resolve_to_enum().is_some() {
        Some(format!(
          "expects 2-element List or Tuple pair elements, but got `{}`",
          expanded.to_brief_string()
        ))
      } else {
        None
      }
    }
    T::AnonymousEnum => Some(
      "expects 2-element List or Tuple pair elements, but got `AnyEnum` (anonymous enum values such as `(:: ...)` are not Lists)"
        .to_owned(),
    ),
    T::Custom(_) if expanded.open_family_name().is_none() => None,
    T::Macro(_) | T::Syntax(_) | T::Variadic(_) => None,
    _ => Some(format!(
      "expects 2-element List or Tuple pair elements, but got `{}`",
      expanded.to_brief_string()
    )),
  }
}

fn check_literal_pairs_list_elements(items: &CalcitList, scope_types: &ScopeTypes) -> Option<(Option<NodeLocation>, String)> {
  if !matches!(items.first(), Some(Calcit::Proc(calcit::CalcitProc::List))) {
    return None;
  }
  if items
    .iter()
    .skip(1)
    .any(|item| matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  {
    return None;
  }
  for item in items.iter().skip(1) {
    if let Calcit::List(sub_items) = item
      && matches!(sub_items.first(), Some(Calcit::Proc(calcit::CalcitProc::List)))
    {
      let has_spread = sub_items
        .iter()
        .skip(1)
        .any(|sub| matches!(sub, Calcit::Syntax(CalcitSyntax::ArgSpread, _)));
      if !has_spread && sub_items.len() - 1 != 2 {
        return Some((
          item.get_location(),
          format!(
            "expects 2-element List or Tuple pair elements, but got literal List of length {}",
            sub_items.len() - 1
          ),
        ));
      }
      continue;
    }
    if let Some(item_ty) = resolve_type_value(item, scope_types)
      && let Some(reason) = pairs_map_element_error(&item_ty)
    {
      return Some((item.get_location(), reason));
    }
  }
  None
}

/// Reject `pairs-map` / `.pairs-map` calls whose argument statically proves
/// non-pair elements or literal wrong-length pair elements, while preserving
/// unknown-length `List<List<T>>`, `List<Dynamic>`, and empty `[]`.
pub(super) fn reject_strict_malformed_pairs_map_input(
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
  if let Some(receiver_ty) = resolve_type_value(arg, scope_types) {
    let receiver_ty = CalcitTypeAnnotation::expand_value_type_aliases(&receiver_ty);
    match receiver_ty.as_ref() {
      CalcitTypeAnnotation::List(elem_ty) => {
        if let Some(reason) = pairs_map_element_error(elem_ty) {
          return Err(CalcitErr::use_msg_stack_location_with_code(
            CalcitErrKind::Type,
            format!("call to `{head}` {reason}"),
            "E_CALL_ARGUMENT_MISMATCH",
            call_stack,
            arg.get_location().or(call_location),
          ));
        }
      }
      CalcitTypeAnnotation::Tuple(slots) => {
        for slot in slots.iter() {
          if let Some(reason) = pairs_map_element_error(slot) {
            return Err(CalcitErr::use_msg_stack_location_with_code(
              CalcitErrKind::Type,
              format!("call to `{head}` {reason}"),
              "E_CALL_ARGUMENT_MISMATCH",
              call_stack,
              arg.get_location().or(call_location),
            ));
          }
        }
      }
      _ => {}
    }
  }
  if let Calcit::List(items) = arg
    && let Some((item_location, reason)) = check_literal_pairs_list_elements(items, scope_types)
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("call to `{head}` {reason}"),
      "E_CALL_ARGUMENT_MISMATCH",
      call_stack,
      item_location.or_else(|| arg.get_location()).or(call_location),
    ));
  }
  Ok(())
}

/// Returns an error description when a receiver is statically known not to be
/// one of the runtime collection types (`List`, `Set`, `Map`, or `Tuple`)
/// accepted by fold-based traversal helpers (`any?`, `every?`, `each`).
/// Open receivers (`Dynamic`, `Never`, unbound type variables/slots, etc.)
/// return `None` so explicit open boundaries retain runtime checks.
fn fold_collection_receiver_error(receiver_type: &Arc<CalcitTypeAnnotation>) -> Option<String> {
  use CalcitTypeAnnotation as T;
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(receiver_type);
  match expanded.as_ref() {
    T::List(_) | T::Set(_) | T::Map(_, _) | T::Tuple(_) => None,
    T::Dynamic | T::Never | T::TypeVar(_) | T::TypeSlot(_) | T::Trait(_) | T::TraitSet(_) => None,
    T::Nullable(inner, _) => fold_collection_receiver_error(inner),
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
          return Some(format!(
            "expects a List, Set, Map, or Tuple collection receiver, but got `{}`",
            expanded.to_brief_string()
          ));
        }
        None
      } else if expanded.resolve_to_struct().is_some() || expanded.resolve_to_enum().is_some() {
        Some(format!(
          "expects a List, Set, Map, or Tuple collection receiver, but got `{}`",
          expanded.to_brief_string()
        ))
      } else {
        None
      }
    }
    T::Custom(_) if expanded.open_family_name().is_none() => None,
    T::Macro(_) | T::Syntax(_) | T::Variadic(_) => None,
    _ => Some(format!(
      "expects a List, Set, Map, or Tuple collection receiver, but got `{}`",
      expanded.to_brief_string()
    )),
  }
}

/// Reject `any?` / `every?` / `each` calls whose receiver is provably not a
/// `List`, `Set`, `Map`, or `Tuple`, while keeping `Dynamic` / open boundaries
/// on the runtime path.
pub(super) fn reject_strict_unsupported_fold_collection_receiver(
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
      "E_CALL_ARGUMENT_MISMATCH",
      call_stack,
      arg.get_location().or(call_location),
    ));
  }
  Ok(())
}

/// Whether a receiver type stays open/polymorphic for public collection update checks.
fn is_open_collection_update_receiver(receiver_type: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  match receiver_type {
    T::Dynamic | T::Never | T::TypeVar(_) | T::Trait(_) | T::TraitSet(_) | T::TypeSlot(_) => true,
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
/// for `calcit.core/assoc`, `calcit.core/update`, and `calcit.core/dissoc`.
/// Returns `true` when a blocking receiver/arity/key error was emitted so callers
/// can skip redundant follow-up parameter diagnostics.
pub(super) fn check_collection_update_call(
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
  if !matches!(op, "assoc" | "update" | "dissoc") {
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
  let is_list = match receiver_type.as_ref() {
    T::List(_) => true,
    T::Tuple(slots) => T::homogeneous_tuple_item(slots).is_some(),
    _ => false,
  };
  let is_map = matches!(receiver_type.as_ref(), T::Map(_, _));
  let expr_str = || {
    format!(
      "{head_form} {}",
      args.iter().map(|arg| format!("{arg}")).collect::<Vec<_>>().join(" ")
    )
  };
  let receiver_location = || receiver.get_location().or_else(|| call_info.call_location.clone());

  if op == "dissoc" {
    if !is_list && !is_map {
      let actual_str = diagnostic_type_string(receiver_type.as_ref());
      gen_check_warning_code_at(
        format!(
          "[Error] Function `calcit.core/dissoc` arg 1 expects a List or Map receiver, but got `{actual_str}` in call at {}/{}\n  Expression: `{}`",
          call_info.file_ns,
          call_info.def_name,
          expr_str(),
        ),
        "E_FN_ARG_TYPE_MISMATCH",
        call_info.file_ns,
        receiver_location(),
        check_warnings,
      );
      return true;
    }
    if !has_unresolved_spread {
      if is_list && args.len() != 2 {
        gen_check_warning_code_at(
          format!(
            "[Error] Function `{head_form}` expects 2 args, got {} in call at {}/{}",
            args.len(),
            call_info.file_ns,
            call_info.def_name,
          ),
          "E_FN_ARITY",
          call_info.file_ns,
          call_info.call_location.clone().or_else(receiver_location),
          check_warnings,
        );
        return true;
      }
      if is_map && args.len() < 2 {
        gen_check_warning_code_at(
          format!(
            "[Error] Function `{head_form}` expects at least 2 args, got {} in call at {}/{}",
            args.len(),
            call_info.file_ns,
            call_info.def_name,
          ),
          "E_FN_ARITY",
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
  let is_enum =
    matches!(receiver_type.as_ref(), T::EnumValue(_) | T::Enum(..) | T::AnonymousEnum) || receiver_type.resolve_to_enum().is_some();

  if !is_list && !is_map && !is_struct && !is_enum {
    let actual_str = diagnostic_type_string(receiver_type.as_ref());
    gen_check_warning_code_at(
      format!(
        "[Error] Function `calcit.core/{op}` arg 1 expects a List, Map, Struct, or Enum receiver, but got `{actual_str}` in call at {}/{}\n  Expression: `{}`",
        call_info.file_ns,
        call_info.def_name,
        expr_str(),
      ),
      "E_FN_ARG_TYPE_MISMATCH",
      call_info.file_ns,
      receiver_location(),
      check_warnings,
    );
    return true;
  }

  // `assoc` on a Struct requires a Tag or String field key at runtime (`&struct:assoc`).
  if op == "assoc"
    && is_struct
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
        key_arg.get_location().or_else(|| call_info.call_location.clone()),
        check_warnings,
      );
      return true;
    }
  }

  false
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::{CalcitEnumDef, CalcitLocal, CalcitStructDef, CalcitStructValue, CalcitSymbolInfo};
  use cirru_edn::EdnTag;

  fn symbol(name: &str) -> Calcit {
    Calcit::Symbol {
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests"),
        at_def: Arc::from("checked_call_contract"),
      }),
      location: None,
    }
  }

  fn result_enum(namespace: &str) -> Arc<CalcitEnumDef> {
    Arc::new(
      CalcitEnumDef::from_struct(CalcitStructValue::from_values(
        Arc::new(CalcitStructDef {
          field_defaults: Default::default(),
          definition_ref: None,
          name: EdnTag::new("Result"),
          fields: Arc::new(vec![EdnTag::new("err"), EdnTag::new("ok")]),
          declaration_fields: None,
          field_types: Arc::new(vec![crate::calcit::DYNAMIC_TYPE.clone(); 2]),
          generics: Arc::new(vec![Arc::from("T"), Arc::from("E")]),
          where_bounds: Arc::new(vec![]),
          impls: vec![],
        }),
        vec![
          Calcit::List(Arc::new(CalcitList::Vector(vec![symbol("E")]))),
          Calcit::List(Arc::new(CalcitList::Vector(vec![symbol("T")]))),
        ],
      ))
      .expect("valid Result enum")
      .with_definition_ref(namespace, "Result"),
    )
  }

  fn local(name: &str, type_info: Arc<CalcitTypeAnnotation>) -> Calcit {
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from(name)),
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.checked-call"),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info,
    })
  }

  #[test]
  fn indexed_sequence_contract_shares_member_type_and_lowering_evidence() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    for (receiver, member) in [
      (Arc::new(CalcitTypeAnnotation::List(number.clone())), number),
      (Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::String)),
    ] {
      for operation in ["first", "last", "nth"] {
        let mut args = vec![local("sequence", receiver.clone())];
        if operation == "nth" {
          args.push(Calcit::Number(0.0));
        }
        let args = CalcitList::from(args.as_slice());
        let contract = resolve_checked_call_contract(calcit::CORE_NS, operation, &args, &ScopeTypes::new())
          .expect("typed sequence access must have one checked contract");
        let expected = contract.expected_types.expect("typed sequence access must prove its parameters");
        assert_eq!(expected[0], receiver);
        if operation == "nth" {
          assert_eq!(expected[1].as_ref(), &CalcitTypeAnnotation::Number);
        }
        assert_eq!(contract.return_type, core_type_ref("Option", vec![member.clone()]));
        assert_eq!(contract.lowering, Some(CheckedCallLowering::TypedOptionalAccess));
      }
    }

    let open = CalcitList::from(&[local("sequence", crate::calcit::DYNAMIC_TYPE.clone())] as &[Calcit]);
    assert!(resolve_checked_call_contract(calcit::CORE_NS, "first", &open, &ScopeTypes::new()).is_none());

    let enum_args = CalcitList::from(&[local("sequence", Arc::new(CalcitTypeAnnotation::AnonymousEnum))] as &[Calcit]);
    let enum_contract = resolve_checked_call_contract(calcit::CORE_NS, "first", &enum_args, &ScopeTypes::new())
      .expect("an enum retains its existing optional access lowering");
    assert_eq!(
      enum_contract.return_type,
      core_type_ref("Option", vec![crate::calcit::DYNAMIC_TYPE.clone()])
    );
    assert_eq!(enum_contract.lowering, Some(CheckedCallLowering::TypedOptionalAccess));
    assert!(resolve_checked_call_contract(calcit::CORE_NS, "nth", &enum_args, &ScopeTypes::new()).is_none());
  }

  #[test]
  fn collection_contract_binds_checking_inference_and_lowering_evidence() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let string = Arc::new(CalcitTypeAnnotation::String);
    let receiver = Arc::new(CalcitTypeAnnotation::List(number.clone()));
    let mapper = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![number.clone()], string.clone()));
    let args = CalcitList::from(&[local("items", receiver.clone()), local("render", mapper)] as &[Calcit]);

    let contract = resolve_checked_call_contract(calcit::CORE_NS, "map", &args, &ScopeTypes::new())
      .expect("typed list map should have one checked contract");
    let expected_types = contract.expected_types.as_ref().expect("typed map should bind checking evidence");
    assert_eq!(expected_types[0], receiver);
    let CalcitTypeAnnotation::Fn(callback) = expected_types[1].as_ref() else {
      panic!("map callback should be checked as a function");
    };
    assert_eq!(callback.arg_types.as_slice(), &[number]);
    assert_eq!(callback.return_type, string);
    assert_eq!(contract.return_type, Arc::new(CalcitTypeAnnotation::List(string)));
    assert_eq!(contract.lowering, Some(CheckedCallLowering::CoreDef("&list:map")));
  }

  #[test]
  fn map_list_kv_contract_preserves_both_map_members_and_callback_output() {
    let key = Arc::new(CalcitTypeAnnotation::Tag);
    let value = Arc::new(CalcitTypeAnnotation::String);
    let output = Arc::new(CalcitTypeAnnotation::Number);
    let receiver = Arc::new(CalcitTypeAnnotation::Map(key.clone(), value.clone()));
    let mapper = Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![key.clone(), value.clone()],
      output.clone(),
    ));
    let args = CalcitList::from(&[local("options", receiver.clone()), local("measure", mapper)] as &[Calcit]);

    let contract = resolve_checked_call_contract(calcit::CORE_NS, "map-list-kv", &args, &ScopeTypes::new())
      .expect("typed map-list-kv should have a checked contract");
    let expected_types = contract.expected_types.as_ref().expect("map-list-kv should bind checking evidence");
    assert_eq!(expected_types[0], receiver);
    let CalcitTypeAnnotation::Fn(callback) = expected_types[1].as_ref() else {
      panic!("map-list-kv callback should be checked as a function");
    };
    assert_eq!(callback.arg_types.as_slice(), &[key, value]);
    assert_eq!(callback.return_type, output);
    assert_eq!(contract.return_type, Arc::new(CalcitTypeAnnotation::List(output)));
    assert_eq!(contract.lowering, None);
  }

  #[test]
  fn map_indexed_contract_preserves_open_members_without_narrowing_them() {
    let dynamic = crate::calcit::DYNAMIC_TYPE.clone();
    let output = Arc::new(CalcitTypeAnnotation::List(dynamic.clone()));
    let receiver = Arc::new(CalcitTypeAnnotation::List(dynamic.clone()));
    let mapper = Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![Arc::new(CalcitTypeAnnotation::Number), dynamic.clone()],
      output.clone(),
    ));
    let args = CalcitList::from(&[local("items", receiver.clone()), local("with-index", mapper)] as &[Calcit]);

    let contract = resolve_checked_call_contract(calcit::CORE_NS, "map-indexed", &args, &ScopeTypes::new())
      .expect("typed map-indexed should derive one receiver-bound contract");
    let expected_types = contract.expected_types.as_ref().expect("map-indexed should bind callback evidence");
    assert_eq!(expected_types[0], receiver);
    let CalcitTypeAnnotation::Fn(callback) = expected_types[1].as_ref() else {
      panic!("map-indexed callback should be checked as a function");
    };
    assert_eq!(callback.arg_types.as_slice(), &[Arc::new(CalcitTypeAnnotation::Number), dynamic]);
    assert_eq!(callback.return_type, output);
    assert_eq!(contract.return_type, Arc::new(CalcitTypeAnnotation::List(output)));
    assert_eq!(contract.lowering, None);
  }

  #[test]
  fn result_map_contract_preserves_ok_error_and_callback_output_types() {
    let input = Arc::new(CalcitTypeAnnotation::Tag);
    let error = Arc::new(CalcitTypeAnnotation::String);
    let output = Arc::new(CalcitTypeAnnotation::Number);
    let receiver = core_type_ref("Result", vec![input.clone(), error.clone()]);
    let mapper = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![input.clone()], output.clone()));
    let args = CalcitList::from(&[local("result", receiver.clone()), local("measure", mapper)] as &[Calcit]);

    let contract = resolve_checked_call_contract(calcit::CORE_NS, "result:map", &args, &ScopeTypes::new())
      .expect("typed result:map should have a checked contract");
    let expected_types = contract.expected_types.as_ref().expect("result:map should bind checking evidence");
    assert_eq!(expected_types[0], receiver);
    let CalcitTypeAnnotation::Fn(callback) = expected_types[1].as_ref() else {
      panic!("result:map callback should be checked as a function");
    };
    assert_eq!(callback.arg_types.as_slice(), &[input]);
    assert_eq!(callback.return_type, output);
    assert_eq!(contract.return_type, core_type_ref("Result", vec![output, error]));
    assert_eq!(contract.lowering, None);
  }

  #[test]
  fn result_map_contract_checks_constructor_produced_core_result_locals() {
    let input = Arc::new(CalcitTypeAnnotation::String);
    let error = Arc::new(CalcitTypeAnnotation::Tag);
    let output = Arc::new(CalcitTypeAnnotation::Number);
    let receiver = Arc::new(CalcitTypeAnnotation::Enum(
      result_enum(calcit::CORE_NS),
      Arc::new(vec![input.clone(), error.clone()]),
    ));
    let mapper = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![input.clone()], output.clone()));
    let args = CalcitList::from(&[local("constructed", receiver.clone()), local("measure", mapper)] as &[Calcit]);

    let contract = resolve_checked_call_contract(calcit::CORE_NS, "result:map", &args, &ScopeTypes::new())
      .expect("constructor-produced core Result should retain its checked map contract");
    let expected_types = contract.expected_types.as_ref().expect("result:map should bind checking evidence");
    assert_eq!(expected_types[0], receiver);
    let CalcitTypeAnnotation::Fn(callback) = expected_types[1].as_ref() else {
      panic!("result:map callback should be checked as a function");
    };
    assert_eq!(callback.arg_types.as_slice(), &[input]);
    assert_eq!(callback.return_type, output);
    assert_eq!(contract.return_type, core_type_ref("Result", vec![output, error]));

    let user_receiver = Arc::new(CalcitTypeAnnotation::Enum(
      result_enum("app.models"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::Tag)]),
    ));
    let user_args = CalcitList::from(&[
      local("user-result", user_receiver),
      local(
        "measure",
        Arc::new(CalcitTypeAnnotation::from_function_parts(
          vec![Arc::new(CalcitTypeAnnotation::String)],
          Arc::new(CalcitTypeAnnotation::Number),
        )),
      ),
    ] as &[Calcit]);
    assert!(
      resolve_checked_call_contract(calcit::CORE_NS, "result:map", &user_args, &ScopeTypes::new()).is_none(),
      "a user enum with the same short name must not acquire the core Result contract"
    );

    let user_ref = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("app.models/Result"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String), Arc::new(CalcitTypeAnnotation::Tag)]),
    ));
    let args = CalcitList::from(&[
      local("user-result-ref", user_ref),
      local(
        "measure",
        Arc::new(CalcitTypeAnnotation::from_function_parts(
          vec![Arc::new(CalcitTypeAnnotation::String)],
          Arc::new(CalcitTypeAnnotation::Number),
        )),
      ),
    ] as &[Calcit]);
    assert!(
      resolve_checked_call_contract(calcit::CORE_NS, "result:map", &args, &ScopeTypes::new()).is_none(),
      "an explicitly user-qualified Result reference must not acquire the core contract"
    );
  }

  #[test]
  fn iteration_contracts_bind_receiver_members_before_callback_preprocessing() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let list_type = Arc::new(CalcitTypeAnnotation::List(number.clone()));
    let predicate = Arc::new(CalcitTypeAnnotation::DynFn);

    for fn_name in ["any?", "every?"] {
      let args = CalcitList::from(&[local("items", list_type.clone()), local("predicate", predicate.clone())] as &[Calcit]);
      let contract = resolve_checked_call_contract(calcit::CORE_NS, fn_name, &args, &ScopeTypes::new())
        .expect("typed collection predicates should have one shared contract");
      let expected = contract.expected_types.expect("predicate contract should carry callback evidence");
      let CalcitTypeAnnotation::Fn(callback) = expected[1].as_ref() else {
        panic!("predicate should receive a concrete callback type");
      };
      assert_eq!(callback.arg_types.as_slice(), std::slice::from_ref(&number));
      assert!(matches!(callback.return_type.as_ref(), CalcitTypeAnnotation::Bool));
      assert!(matches!(contract.return_type.as_ref(), CalcitTypeAnnotation::Bool));
    }

    let each_args = CalcitList::from(&[local("items", list_type), local("effect", predicate)] as &[Calcit]);
    let each_contract = resolve_checked_call_contract(calcit::CORE_NS, "each", &each_args, &ScopeTypes::new())
      .expect("typed each should share the receiver-bound callback contract");
    let expected = each_contract.expected_types.expect("each should carry callback evidence");
    let CalcitTypeAnnotation::Fn(callback) = expected[1].as_ref() else {
      panic!("each should receive a concrete callback type");
    };
    assert_eq!(callback.arg_types.as_slice(), std::slice::from_ref(&number));
    assert!(matches!(callback.return_type.as_ref(), CalcitTypeAnnotation::Dynamic));
    assert!(matches!(each_contract.return_type.as_ref(), CalcitTypeAnnotation::Unit));
  }

  #[test]
  fn iteration_contracts_keep_syntax_members_open_and_map_pairs_shaped() {
    let syntax = Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(calcit::MacroSyntaxType::Syntax)));
    for member in [syntax.clone(), Arc::new(CalcitTypeAnnotation::List(syntax.clone()))] {
      let syntax_args = CalcitList::from(&[
        local("forms", Arc::new(CalcitTypeAnnotation::List(member))),
        local("predicate", Arc::new(CalcitTypeAnnotation::DynFn)),
      ] as &[Calcit]);
      for name in ["filter", "map"] {
        let contract = resolve_checked_call_contract(calcit::CORE_NS, name, &syntax_args, &ScopeTypes::new())
          .expect("macro syntax collections retain their lowering target");
        assert!(contract.expected_types.is_none());
        assert!(contract.lowering.is_some());
      }
    }
    assert!(!is_syntax_member(&CalcitTypeAnnotation::List(crate::calcit::DYNAMIC_TYPE.clone())));
    let syntax_args = CalcitList::from(&[
      local("forms", Arc::new(CalcitTypeAnnotation::List(syntax))),
      local("predicate", Arc::new(CalcitTypeAnnotation::DynFn)),
    ] as &[Calcit]);
    let syntax_contract = resolve_checked_call_contract(calcit::CORE_NS, "every?", &syntax_args, &ScopeTypes::new())
      .expect("syntax iteration should retain a non-generic open callback contract");
    assert!(matches!(
      syntax_contract.expected_types.as_ref().unwrap()[1].as_ref(),
      CalcitTypeAnnotation::DynFn
    ));

    let map_type = Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Number),
    ));
    let map_args = CalcitList::from(&[
      local("entries", map_type),
      local("predicate", Arc::new(CalcitTypeAnnotation::DynFn)),
    ] as &[Calcit]);
    let map_contract = resolve_checked_call_contract(calcit::CORE_NS, "any?", &map_args, &ScopeTypes::new())
      .expect("map iteration should preserve its pair shape");
    let CalcitTypeAnnotation::Fn(callback) = map_contract.expected_types.as_ref().unwrap()[1].as_ref() else {
      panic!("map predicate should be checked as a function");
    };
    assert!(matches!(
      callback.arg_types.as_slice(),
      [pair]
        if matches!(
          pair.as_ref(),
          CalcitTypeAnnotation::Tuple(slots)
            if slots.len() == 2
              && matches!(slots[0].as_ref(), CalcitTypeAnnotation::Tag)
              && matches!(slots[1].as_ref(), CalcitTypeAnnotation::Number)
        )
    ));
  }

  #[test]
  fn get_update_and_filter_share_receiver_bound_types() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let string = Arc::new(CalcitTypeAnnotation::String);
    let map_type = Arc::new(CalcitTypeAnnotation::Map(string.clone(), number.clone()));
    let get_args = CalcitList::from(&[local("counts", map_type), Calcit::Str(Arc::from("a"))] as &[Calcit]);
    let get_contract = resolve_checked_call_contract(calcit::CORE_NS, "get", &get_args, &ScopeTypes::new())
      .expect("typed map get should have one checked contract");
    assert_eq!(get_contract.expected_types.as_ref().unwrap()[1], string);
    assert_eq!(get_contract.return_type, core_type_ref("Option", vec![number.clone()]));
    assert_eq!(get_contract.lowering, Some(CheckedCallLowering::TypedOptionalAccess));

    let list_type = Arc::new(CalcitTypeAnnotation::List(number.clone()));
    let updater = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![number.clone()], number.clone()));
    let update_args =
      CalcitList::from(&[local("items", list_type.clone()), Calcit::Number(0.0), local("increment", updater)] as &[Calcit]);
    let update_contract = resolve_checked_call_contract(calcit::CORE_NS, "update", &update_args, &ScopeTypes::new())
      .expect("typed list update should have one checked contract");
    assert_eq!(update_contract.return_type, list_type);
    let CalcitTypeAnnotation::Fn(callback) = update_contract.expected_types.as_ref().unwrap()[2].as_ref() else {
      panic!("update callback should be checked as a function");
    };
    assert_eq!(callback.arg_types.as_slice(), std::slice::from_ref(&number));
    assert_eq!(callback.return_type, number);

    let set_type = Arc::new(CalcitTypeAnnotation::Set(number));
    let predicate = Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![Arc::new(CalcitTypeAnnotation::Number)],
      Arc::new(CalcitTypeAnnotation::Bool),
    ));
    let filter_args = CalcitList::from(&[local("ids", set_type.clone()), local("positive?", predicate)] as &[Calcit]);
    let filter_contract = resolve_checked_call_contract(calcit::CORE_NS, "filter", &filter_args, &ScopeTypes::new())
      .expect("typed set filter should have one checked contract");
    assert_eq!(filter_contract.return_type, set_type);
    assert_eq!(filter_contract.lowering, Some(CheckedCallLowering::CoreDef("&set:filter")));
  }

  #[test]
  fn open_receivers_keep_the_compatibility_path() {
    let args = CalcitList::from(&[
      local("items", crate::calcit::DYNAMIC_TYPE.clone()),
      local("mapper", Arc::new(CalcitTypeAnnotation::DynFn)),
    ] as &[Calcit]);
    assert!(resolve_checked_call_contract(calcit::CORE_NS, "map", &args, &ScopeTypes::new()).is_none());

    let predicate_args = CalcitList::from(&[
      local("items", crate::calcit::DYNAMIC_TYPE.clone()),
      local("predicate", Arc::new(CalcitTypeAnnotation::DynFn)),
    ] as &[Calcit]);
    assert!(
      resolve_checked_call_contract(calcit::CORE_NS, "every?", &predicate_args, &ScopeTypes::new()).is_none(),
      "an open receiver must not invent a callback member type"
    );

    let slot_args = CalcitList::from(&[
      local("items", Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("unbound-items")))),
      local("mapper", Arc::new(CalcitTypeAnnotation::DynFn)),
    ] as &[Calcit]);
    assert!(resolve_checked_call_contract(calcit::CORE_NS, "map", &slot_args, &ScopeTypes::new()).is_none());

    let syntax_args = CalcitList::from(&[
      local(
        "forms",
        Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(
          calcit::MacroSyntaxType::Syntax,
        ))))),
      ),
      local("transform", Arc::new(CalcitTypeAnnotation::DynFn)),
    ] as &[Calcit]);
    let syntax_contract = resolve_checked_call_contract(calcit::CORE_NS, "map", &syntax_args, &ScopeTypes::new())
      .expect("a proven Syntax list should retain its existing lowering");
    assert!(syntax_contract.expected_types.is_none());
    assert_eq!(syntax_contract.lowering, Some(CheckedCallLowering::CoreDef("&list:map")));
  }

  #[test]
  fn map_lookup_preserves_cross_namespace_keys_and_nested_option_payloads() {
    let account = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from("accounts/User"), Arc::new(vec![])));
    let optional_number = core_type_ref("Option", vec![Arc::new(CalcitTypeAnnotation::Number)]);
    let receiver = Arc::new(CalcitTypeAnnotation::Map(account.clone(), optional_number.clone()));
    let args = CalcitList::from(&[local("scores", receiver), local("account", account.clone())] as &[Calcit]);

    let contract = resolve_checked_call_contract(calcit::CORE_NS, "get", &args, &ScopeTypes::new())
      .expect("a cross-namespace nominal key remains a valid typed map lookup");
    assert_eq!(contract.expected_types.as_ref().unwrap()[1], account);
    assert_eq!(
      contract.return_type,
      core_type_ref("Option", vec![optional_number]),
      "lookup absence must not flatten a field payload that is already Option"
    );
  }

  #[test]
  fn pairs_map_preserves_tuple_key_and_value_types() {
    let key = Arc::new(CalcitTypeAnnotation::String);
    let val = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)));
    let tuple = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![key.clone(), val.clone()])));
    let receiver = Arc::new(CalcitTypeAnnotation::List(tuple));
    let args = CalcitList::from(&[local("pairs", receiver)] as &[Calcit]);

    let contract = resolve_checked_call_contract(calcit::CORE_NS, "pairs-map", &args, &ScopeTypes::new())
      .expect("pairs-map should resolve a checked call contract for List of Tuples");
    assert_eq!(contract.return_type, Arc::new(CalcitTypeAnnotation::Map(key, val)));
  }

  #[test]
  fn pairs_map_accepts_heterogeneous_valid_tuple_and_classifies_element_shapes() {
    let tuple_pair_a = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Number),
    ])));
    let tuple_pair_b = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::Bool),
    ])));
    let mixed_tuple = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![tuple_pair_a.clone(), tuple_pair_b])));
    let args = CalcitList::from(&[local("mixed", mixed_tuple)] as &[Calcit]);
    let contract = resolve_checked_call_contract(calcit::CORE_NS, "pairs-map", &args, &ScopeTypes::new())
      .expect("heterogeneous Tuple of 2-tuples should resolve an open Map contract");
    assert_eq!(
      contract.return_type,
      Arc::new(CalcitTypeAnnotation::Map(
        crate::calcit::DYNAMIC_TYPE.clone(),
        crate::calcit::DYNAMIC_TYPE.clone()
      ))
    );

    assert!(pairs_map_element_error(&tuple_pair_a).is_none());
    assert!(pairs_map_element_error(&Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number)))).is_none());
    assert!(pairs_map_element_error(&crate::calcit::DYNAMIC_TYPE).is_none());
    assert!(pairs_map_element_error(&crate::calcit::type_annotation::NEVER_TYPE).is_none());

    assert!(pairs_map_element_error(&Arc::new(CalcitTypeAnnotation::Number)).is_some());
    assert!(pairs_map_element_error(&Arc::new(CalcitTypeAnnotation::AnonymousEnum)).is_some());
    assert!(
      pairs_map_element_error(&Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![Arc::new(
        CalcitTypeAnnotation::Tag
      )]))))
      .is_some()
    );
    assert!(
      pairs_map_element_error(&Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Tag),
        Arc::new(CalcitTypeAnnotation::Number),
        Arc::new(CalcitTypeAnnotation::Bool),
      ]))))
      .is_some()
    );
  }

  #[test]
  fn fold_collection_receiver_error_distinguishes_supported_open_and_closed_types() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let list_ty = Arc::new(CalcitTypeAnnotation::List(number.clone()));
    let set_ty = Arc::new(CalcitTypeAnnotation::Set(number.clone()));
    let map_ty = Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), number.clone()));
    let tuple_ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      number.clone(),
      Arc::new(CalcitTypeAnnotation::String),
    ])));

    for supported in [&list_ty, &set_ty, &map_ty, &tuple_ty] {
      assert!(
        fold_collection_receiver_error(supported).is_none(),
        "expected supported: {supported}"
      );
    }

    for open in [
      &crate::calcit::DYNAMIC_TYPE,
      &crate::calcit::type_annotation::NEVER_TYPE,
      &Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T"))),
      &Arc::new(CalcitTypeAnnotation::TypeSlot(Arc::from("unbound-slot"))),
      &Arc::new(CalcitTypeAnnotation::Nullable(list_ty, crate::calcit::NullableOrigin::Inferred)),
    ] {
      assert!(fold_collection_receiver_error(open).is_none(), "expected open: {open}");
    }

    let any_struct_ty = CalcitTypeAnnotation::parse_type_annotation_form(&symbol("AnyStruct"));
    let any_enum_ty = CalcitTypeAnnotation::parse_type_annotation_form(&symbol("AnyEnum"));
    let result_enum_ty = Arc::new(CalcitTypeAnnotation::Enum(
      result_enum(calcit::CORE_NS),
      Arc::new(vec![number.clone(), Arc::new(CalcitTypeAnnotation::String)]),
    ));
    for unsupported in [
      &number,
      &Arc::new(CalcitTypeAnnotation::String),
      &Arc::new(CalcitTypeAnnotation::Bool),
      &Arc::new(CalcitTypeAnnotation::Tag),
      &Arc::new(CalcitTypeAnnotation::Nil),
      &Arc::new(CalcitTypeAnnotation::Unit),
      &Arc::new(CalcitTypeAnnotation::AnonymousEnum),
      &Arc::new(CalcitTypeAnnotation::FfiResource),
      &Arc::new(CalcitTypeAnnotation::JsObject),
      &any_struct_ty,
      &any_enum_ty,
      &result_enum_ty,
      &Arc::new(CalcitTypeAnnotation::Nullable(
        number.clone(),
        crate::calcit::NullableOrigin::Inferred,
      )),
    ] {
      assert!(
        fold_collection_receiver_error(unsupported).is_some(),
        "expected unsupported: {unsupported}"
      );
    }
  }

  #[test]
  fn collection_update_call_checks_closed_receivers_and_dissoc_arity() {
    let make_fn = |name: &str| CalcitFn {
      name: Arc::from(name),
      def_ns: Arc::from(calcit::CORE_NS),
      def_ref: None,
      usage: Default::default(),
      scope: Arc::new(Default::default()),
      args: Arc::new(calcit::CalcitFnArgs::Args(vec![])),
      call_shape: calcit::CalcitFnCallShape::fixed(0),
      body: vec![],
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      return_type: calcit::DYNAMIC_TYPE.clone(),
      arg_types: vec![],
      rest_type: None,
    };
    let head = |name: &str| {
      Calcit::Import(calcit::CalcitImport {
        ns: Arc::from(calcit::CORE_NS),
        def: Arc::from(name),
        info: Arc::new(calcit::ImportInfo::Core {
          at_ns: Arc::from("tests.collection-update"),
        }),
        def_id: None,
      })
    };
    let call_info = CallTypeCheckInfo {
      file_ns: "tests.collection-update",
      def_name: "demo",
      call_location: None,
    };
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let list_num = Arc::new(CalcitTypeAnnotation::List(number.clone()));
    let map_tag_num = Arc::new(CalcitTypeAnnotation::Map(Arc::new(CalcitTypeAnnotation::Tag), number.clone()));
    let mixed_tuple = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      number,
      Arc::new(CalcitTypeAnnotation::String),
    ])));

    for (op, args, expected_code) in [
      (
        "assoc",
        vec![Calcit::Number(42.0), Calcit::Tag(EdnTag::new("x")), Calcit::Number(1.0)],
        "E_FN_ARG_TYPE_MISMATCH",
      ),
      (
        "update",
        vec![
          Calcit::Number(42.0),
          Calcit::Tag(EdnTag::new("x")),
          local("f", Arc::new(CalcitTypeAnnotation::DynFn)),
        ],
        "E_FN_ARG_TYPE_MISMATCH",
      ),
      (
        "dissoc",
        vec![Calcit::Number(42.0), Calcit::Tag(EdnTag::new("x"))],
        "E_FN_ARG_TYPE_MISMATCH",
      ),
      (
        "dissoc",
        vec![local("xs", mixed_tuple), Calcit::Number(0.0)],
        "E_FN_ARG_TYPE_MISMATCH",
      ),
      (
        "dissoc",
        vec![
          local("enum-val", Arc::new(CalcitTypeAnnotation::AnonymousEnum)),
          Calcit::Number(0.0),
        ],
        "E_FN_ARG_TYPE_MISMATCH",
      ),
      ("dissoc", vec![local("xs", list_num.clone())], "E_FN_ARITY"),
      (
        "dissoc",
        vec![local("xs", list_num.clone()), Calcit::Number(0.0), Calcit::Number(1.0)],
        "E_FN_ARITY",
      ),
      ("dissoc", vec![local("m", map_tag_num.clone())], "E_FN_ARITY"),
    ] {
      let warnings = RefCell::new(vec![]);
      let fn_info = make_fn(op);
      let handled = check_collection_update_call(
        &fn_info,
        &head(op),
        &CalcitList::from(args.as_slice()),
        &ScopeTypes::new(),
        &call_info,
        &warnings,
      );
      assert!(handled, "{op} should reject {args:?}");
      let warnings = warnings.borrow();
      assert_eq!(warnings.len(), 1, "{op}: {warnings:?}");
      assert_eq!(warnings[0].code(), Some(expected_code), "{op}: {warnings:?}");
    }

    for (op, args) in [
      ("dissoc", vec![local("xs", list_num), Calcit::Number(0.0)]),
      ("dissoc", vec![local("m", map_tag_num.clone()), Calcit::Tag(EdnTag::new("a"))]),
      (
        "dissoc",
        vec![
          local("m", map_tag_num),
          Calcit::Tag(EdnTag::new("a")),
          Calcit::Tag(EdnTag::new("b")),
        ],
      ),
      (
        "assoc",
        vec![
          local("open", calcit::DYNAMIC_TYPE.clone()),
          Calcit::Tag(EdnTag::new("x")),
          Calcit::Number(1.0),
        ],
      ),
      (
        "update",
        vec![
          local("open", calcit::DYNAMIC_TYPE.clone()),
          Calcit::Tag(EdnTag::new("x")),
          local("f", Arc::new(CalcitTypeAnnotation::DynFn)),
        ],
      ),
      (
        "dissoc",
        vec![local("open", calcit::DYNAMIC_TYPE.clone()), Calcit::Tag(EdnTag::new("x"))],
      ),
    ] {
      let warnings = RefCell::new(vec![]);
      let fn_info = make_fn(op);
      let handled = check_collection_update_call(
        &fn_info,
        &head(op),
        &CalcitList::from(args.as_slice()),
        &ScopeTypes::new(),
        &call_info,
        &warnings,
      );
      assert!(!handled, "{op} should accept {args:?}");
      assert!(warnings.borrow().is_empty(), "{op}: {:?}", warnings.borrow());
    }
  }
}
