use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::Arc;

use super::super::checked_call_contract::{instantiate_fn_case_expected_types, resolve_checked_call_contract, select_fn_case};
use super::super::type_inference::infer_struct_field_type;
use super::super::{ScopeTypes, resolve_type_value};
use crate::calcit::{self, Calcit, CalcitFn, CalcitList, CalcitProc, CalcitTypeAnnotation};
use crate::program;

/// Contracts for functions that invoke a callback, not functions that merely
/// accept a callable as stored data (for example a Struct field in `assoc`).
pub(in super::super::super) fn specialize_core_callback_expected_types(
  fn_info: &CalcitFn,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  let specialized = specialize_core_callback_expected_types_inner(fn_info, args, scope_types, expected_types)?;
  Some(carry_callback_slot_features(expected_types, specialized))
}

/// Arity for core functions whose receiver-specialized callback contracts
/// can be refreshed after earlier arguments are preprocessed.
pub(in super::super::super) fn core_callback_refresh_arity(fn_info: &CalcitFn) -> Option<usize> {
  if fn_info.def_ns.as_ref() != calcit::CORE_NS {
    return None;
  }
  match fn_info.name.as_ref() {
    "fold" | "foldl" | "reduce" => Some(3),
    _ => None,
  }
}

fn specialize_core_callback_expected_types_inner(
  fn_info: &CalcitFn,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if fn_info.def_ns.as_ref() != calcit::CORE_NS {
    return None;
  }
  match fn_info.name.as_ref() {
    "fold" | "foldl" | "reduce" => specialize_collection_fold_expected_types(args, scope_types, expected_types),
    _ => None,
  }
}

/// Reuse builtin callback relations for direct calls and resolved methods.
pub(in super::super::super) fn specialize_proc_callback_expected_types(
  proc: CalcitProc,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  let specialized = specialize_proc_callback_expected_types_inner(proc, args, scope_types, expected_types)?;
  Some(carry_callback_slot_features(expected_types, specialized))
}

fn specialize_proc_callback_expected_types_inner(
  proc: CalcitProc,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  match proc {
    CalcitProc::Foldl | CalcitProc::NativeMapFoldKv | CalcitProc::NativeListFoldl | CalcitProc::NativeListFoldlShortcut => {
      specialize_collection_fold_expected_types(args, scope_types, expected_types)
    }
    CalcitProc::Sort | CalcitProc::NativeListSort => specialize_collection_sort_expected_types(args, scope_types, expected_types),
    _ => None,
  }
}

pub(in super::super::super) fn specialize_core_expected_types(
  fn_info: &CalcitFn,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  let specialized = specialize_core_expected_types_inner(fn_info, args, scope_types, expected_types)?;
  Some(carry_callback_slot_features(expected_types, specialized))
}

/// Call-site contracts rebuild callback slot types from their parts, which
/// drops the schema's `:features`; copy them back so a `:pass` slot keeps
/// accepting effectful callbacks (#2726).
pub(in super::super::super) fn carry_callback_slot_features(
  declared: &[Arc<CalcitTypeAnnotation>],
  specialized: Vec<Arc<CalcitTypeAnnotation>>,
) -> Vec<Arc<CalcitTypeAnnotation>> {
  specialized
    .into_iter()
    .enumerate()
    .map(|(idx, slot)| {
      // A bare `Fn` or `Dynamic` slot accepts any callable; once a contract
      // narrows it to a typed callback it keeps accepting any effect, like a
      // `:pass` slot.
      let features = match declared.get(idx).map(|item| item.as_ref()) {
        Some(CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Dynamic) => {
          Arc::new(HashSet::from([cirru_edn::EdnTag::from(crate::calcit::PASS_EFFECTS_FEATURE)]))
        }
        Some(item) => match item.resolve_to_fn() {
          Some(declared_fn) if !declared_fn.features.is_empty() => declared_fn.features.clone(),
          _ => return slot,
        },
        None => return slot,
      };
      match slot.as_ref() {
        CalcitTypeAnnotation::Fn(signature) if signature.features.is_empty() => {
          let mut signature = signature.as_ref().clone();
          signature.features = features;
          Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature)))
        }
        _ => slot,
      }
    })
    .collect()
}

fn specialize_core_expected_types_inner(
  fn_info: &CalcitFn,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if fn_info.def_ns.as_ref() == calcit::CORE_NS {
    if let Some(contract) = resolve_checked_call_contract(&fn_info.def_ns, &fn_info.name, args, scope_types) {
      return contract.expected_types;
    }
    if let Some(expected) = specialize_core_callback_expected_types(fn_info, args, scope_types, expected_types) {
      return Some(expected);
    }
  }
  if let CalcitTypeAnnotation::Fn(schema_fn) = program::lookup_def_schema(&fn_info.def_ns, &fn_info.name).as_ref()
    && !schema_fn.cases.is_empty()
    && let Some(case) = select_fn_case(schema_fn, &fn_info.def_ns, args, scope_types)
    && let Some(instantiated) = instantiate_fn_case_expected_types(&case, &fn_info.def_ns, args, scope_types)
  {
    return Some(instantiated);
  }
  if fn_info.def_ns.as_ref() != calcit::CORE_NS {
    return None;
  }
  let required_arity = match fn_info.name.as_ref() {
    "assoc" | "update" => 3,
    _ => return None,
  };
  if expected_types.len() < required_arity || args.len() < required_arity {
    return None;
  }
  let receiver = args.first()?;
  let receiver_type = resolve_type_value(receiver, scope_types)?;
  let expanded_receiver = CalcitTypeAnnotation::expand_value_type_aliases(&receiver_type);

  match fn_info.name.as_ref() {
    "assoc" => specialize_assoc_expected_types(args, expanded_receiver.as_ref(), scope_types, expected_types),
    "update" => specialize_update_expected_types(args, expanded_receiver.as_ref(), scope_types, expected_types),
    _ => None,
  }
}

/// Keep accumulator evidence independent of an explicitly open receiver.
/// An open member stays Dynamic; reducer result proof remains a separate obligation.
pub(in super::super::super) fn specialize_collection_fold_expected_types(
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if expected_types.len() < 3 || args.len() < 3 {
    return None;
  }
  let raw_receiver_type = resolve_type_value(args.first()?, scope_types)?;
  let receiver_type = CalcitTypeAnnotation::expand_value_type_aliases(&raw_receiver_type);
  let shortcut = expected_types.len() == 4;
  if shortcut
    && matches!(expected_types[0].as_ref(), CalcitTypeAnnotation::List(_))
    && matches!(receiver_type.as_ref(), CalcitTypeAnnotation::Map(..) | CalcitTypeAnnotation::Set(_))
  {
    return None;
  }
  let separate_key_value = !shortcut
    && expected_types[2]
      .resolve_to_nonoptional_fn()
      .is_some_and(|callback| callback.arg_types.len() == 3);
  let callback = resolve_type_value(args.get(if shortcut { 3 } else { 2 })?, scope_types)
    .and_then(|annotation| annotation.resolve_to_nonoptional_fn());
  let member_types = match receiver_type.as_ref() {
    CalcitTypeAnnotation::Map(key, value) if separate_key_value => vec![key.clone(), value.clone()],
    CalcitTypeAnnotation::List(item_type) | CalcitTypeAnnotation::Set(item_type)
      if !separate_key_value && !super::super::checked_call_contract::is_syntax_member(item_type) =>
    {
      vec![item_type.clone()]
    }
    CalcitTypeAnnotation::Tuple(slots)
      if !separate_key_value
        && CalcitTypeAnnotation::homogeneous_tuple_item(slots)
          .is_some_and(|item_type| !super::super::checked_call_contract::is_syntax_member(item_type)) =>
    {
      vec![CalcitTypeAnnotation::homogeneous_tuple_item(slots).expect("checked").clone()]
    }
    CalcitTypeAnnotation::Map(key, value) if !shortcut => {
      // Runtime pairs are Lists. Preserve callbacks that explicitly consume
      // that open representation, while inferring exact slots for new code.
      let pair = callback
        .as_ref()
        .and_then(|signature| signature.arg_types.get(1))
        .map(CalcitTypeAnnotation::expand_schema_alias)
        .filter(|parameter| {
          matches!(parameter.as_ref(), CalcitTypeAnnotation::List(item) if matches!(item.as_ref(), CalcitTypeAnnotation::Dynamic))
        })
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![key.clone(), value.clone()]))));
      vec![pair]
    }
    CalcitTypeAnnotation::Map(_, _) => vec![Arc::new(CalcitTypeAnnotation::List(crate::calcit::DYNAMIC_TYPE.clone()))],
    CalcitTypeAnnotation::Dynamic if !separate_key_value => vec![crate::calcit::DYNAMIC_TYPE.clone()],
    _ if !separate_key_value && !shortcut => {
      let foldable_trait = calcit::CalcitTrait::new_reference("calcit.core/Foldable");
      if receiver_type.satisfies_trait_bound(&foldable_trait) {
        let item = CalcitTypeAnnotation::project_associated_type_for_trait(
          receiver_type.clone(),
          cirru_edn::EdnTag::new("Item"),
          Some("calcit.core/Foldable"),
        );
        if !matches!(item.as_ref(), CalcitTypeAnnotation::AssocType(..)) {
          vec![item]
        } else {
          return None;
        }
      } else {
        return None;
      }
    }
    _ => return None,
  };
  let initial = args.get(1)?;
  let mut accumulator_type = resolve_type_value(initial, scope_types)?;
  if let Some(ref callback) = callback
    && let Some(parameter) = callback.expected_arg_type(0)
    && (super::super::empty_container_has_no_type_evidence(initial, parameter)
      || super::super::type_inference::has_inferred_empty_slot(&accumulator_type))
  {
    // Infer the callback's inputs from the seed and actual collection members,
    // including a generic rest callback such as concat. Its declared output
    // never supplies evidence for its own accumulator input.
    let mut actual = vec![accumulator_type.clone()];
    actual.extend(member_types.iter().cloned());
    let mut expected = callback.arg_types.clone();
    expected.extend(callback.rest_type.iter().cloned());
    let mut proof = scope_types.call_type_proof(&callback.generics, &expected, &actual);
    let proven = actual.iter().enumerate().all(|(index, actual)| {
      callback
        .expected_arg_type(index)
        .is_some_and(|expected| proof.prove(actual, expected).is_proven())
    });
    if proven
      && let Some(parameter) = proof.result(parameter)
      && accumulator_type.is_proven_for(&parameter)
    {
      accumulator_type = parameter;
    }
  }
  let mut specialized = expected_types.to_vec();
  specialized[0] = receiver_type;
  specialized[1] = accumulator_type.clone();
  let shortcut_default_type = if shortcut {
    let default_arg = args.get(2)?;
    let default_type = resolve_type_value(default_arg, scope_types)?;
    specialized[2] = default_type.clone();
    Some(default_type)
  } else {
    None
  };
  let mut callback_inputs = vec![accumulator_type.clone()];
  callback_inputs.extend(member_types);
  let callback_return = if let Some(default_type) = shortcut_default_type {
    if let Some((cb_acc, cb_ret)) = callback.as_ref().and_then(|sig| sig.return_type.extract_fold_step_inners()) {
      let exp_acc = if accumulator_type.contains_never() && accumulator_type.is_proven_for(&cb_acc) {
        cb_acc
      } else {
        accumulator_type
      };
      let exp_ret = if default_type.contains_never() && default_type.is_proven_for(&cb_ret) {
        cb_ret
      } else {
        default_type
      };
      CalcitTypeAnnotation::core_fold_step_type(exp_acc, exp_ret)
    } else {
      crate::calcit::DYNAMIC_TYPE.clone()
    }
  } else {
    accumulator_type
  };
  specialized[if shortcut { 3 } else { 2 }] = Arc::new(CalcitTypeAnnotation::from_function_parts(callback_inputs, callback_return));
  Some(carry_callback_slot_features(expected_types, specialized))
}

pub(in super::super::super) fn specialize_collection_sort_expected_types(
  args: &CalcitList,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if expected_types.len() < 2 || args.len() < 2 {
    return None;
  }
  let receiver_type = resolve_type_value(args.first()?, scope_types)?;
  let CalcitTypeAnnotation::List(item_type) = receiver_type.as_ref() else {
    return None;
  };
  let mut specialized = expected_types.to_vec();
  specialized[0] = receiver_type.clone();
  if super::super::checked_call_contract::is_syntax_member(item_type) {
    specialized[1] = Arc::new(CalcitTypeAnnotation::DynFn);
    return Some(specialized);
  }
  specialized[1] = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![item_type.clone(), item_type.clone()],
    Arc::new(CalcitTypeAnnotation::Number),
  ));
  Some(carry_callback_slot_features(expected_types, specialized))
}

pub(super) fn specialize_core_rest_type(
  fn_info: &CalcitFn,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if fn_info.def_ns.as_ref() != calcit::CORE_NS || fn_info.name.as_ref() != "dissoc" || args.len() < 2 {
    return None;
  }

  let receiver_type = CalcitTypeAnnotation::expand_value_type_aliases(&resolve_type_value(args.first()?, scope_types)?);
  match receiver_type.as_ref() {
    CalcitTypeAnnotation::List(_) => Some(Arc::new(CalcitTypeAnnotation::Number)),
    CalcitTypeAnnotation::Tuple(slots) if CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some() => {
      Some(Arc::new(CalcitTypeAnnotation::Number))
    }
    CalcitTypeAnnotation::Map(key_type, _) => Some(key_type.clone()),
    _ => None,
  }
}

pub(super) fn split_trailing_rest_type(
  arg_types: &[Arc<CalcitTypeAnnotation>],
) -> (&[Arc<CalcitTypeAnnotation>], Option<&Arc<CalcitTypeAnnotation>>) {
  match arg_types.last().map(Arc::as_ref) {
    Some(CalcitTypeAnnotation::Variadic(inner_type)) => (&arg_types[..arg_types.len() - 1], Some(inner_type)),
    _ => (arg_types, None),
  }
}

pub(super) fn expected_types_with_rest<'a>(
  fixed_types: &'a [Arc<CalcitTypeAnnotation>],
  rest_type: Option<&Arc<CalcitTypeAnnotation>>,
) -> Cow<'a, [Arc<CalcitTypeAnnotation>]> {
  let Some(rest_type) = rest_type else {
    return Cow::Borrowed(fixed_types);
  };
  let mut expected_types = Vec::with_capacity(fixed_types.len() + 1);
  expected_types.extend_from_slice(fixed_types);
  expected_types.push(Arc::new(CalcitTypeAnnotation::Variadic(rest_type.clone())));
  Cow::Owned(expected_types)
}

fn specialize_assoc_expected_types(
  args: &CalcitList,
  receiver_type: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  let receiver = args.first()?;
  let mut specialized = expected_types.to_vec();
  match receiver_type {
    CalcitTypeAnnotation::List(item_type) => {
      specialized[1] = Arc::new(CalcitTypeAnnotation::Number);
      specialized[2] = item_type.clone();
    }
    CalcitTypeAnnotation::Tuple(slots) => {
      let item_type = CalcitTypeAnnotation::homogeneous_tuple_item(slots)?;
      specialized[1] = Arc::new(CalcitTypeAnnotation::Number);
      specialized[2] = item_type.clone();
    }
    CalcitTypeAnnotation::Map(key_type, value_type) => {
      // Empty Map slots carry no member constraint. Keep the callee generics
      // so the new key/value supply evidence instead of requiring Never.
      if !matches!(key_type.as_ref(), CalcitTypeAnnotation::Never) {
        specialized[1] = key_type.clone();
      }
      if !matches!(value_type.as_ref(), CalcitTypeAnnotation::Never) {
        specialized[2] = value_type.clone();
      }
    }
    value if value.resolve_to_enum().is_some() => {
      specialized[1] = Arc::new(CalcitTypeAnnotation::Number);
    }
    value if is_direct_struct_receiver(value) => {
      let field_name = match args.get(1)? {
        Calcit::Tag(tag) => tag.ref_str(),
        Calcit::Str(text) => text.as_ref(),
        Calcit::Symbol { sym, .. } => sym.as_ref(),
        _ => return None,
      };
      specialized[2] = infer_struct_field_type(receiver, field_name, scope_types)?;
    }
    _ => return None,
  }
  Some(specialized)
}

pub(in super::super::super) fn is_direct_struct_receiver(value: &CalcitTypeAnnotation) -> bool {
  matches!(value, CalcitTypeAnnotation::Struct(_, _))
    || (matches!(value, CalcitTypeAnnotation::TypeRef(_, _)) && value.resolve_to_struct().is_some())
}

fn specialize_update_expected_types(
  args: &CalcitList,
  receiver_type: &CalcitTypeAnnotation,
  scope_types: &ScopeTypes,
  expected_types: &[Arc<CalcitTypeAnnotation>],
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  let receiver = args.first()?;
  let mut specialized = expected_types.to_vec();
  let is_any_struct = receiver_type.open_family_name() == Some("AnyStruct");
  let is_plain_struct = is_direct_struct_receiver(receiver_type)
    && !receiver_type.has_attached_trait_impl(&calcit::CalcitTrait::new_reference("calcit.core/Updatable"));
  if !is_plain_struct && !is_any_struct {
    return None;
  }
  // `calcit.core/update` requires a Tag field key on plain Struct receivers via `decode-map-as`.
  specialized[1] = Arc::new(CalcitTypeAnnotation::Tag);
  if is_plain_struct
    && let Some(field_name) = match args.get(1) {
      Some(Calcit::Tag(tag)) => Some(tag.ref_str()),
      Some(Calcit::Str(text)) => Some(text.as_ref()),
      Some(Calcit::Symbol { sym, .. }) => Some(sym.as_ref()),
      _ => None,
    }
    && let Some(value_type) = infer_struct_field_type(receiver, field_name, scope_types)
  {
    specialized[2] = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![value_type.clone()], value_type));
  }
  Some(specialized)
}
