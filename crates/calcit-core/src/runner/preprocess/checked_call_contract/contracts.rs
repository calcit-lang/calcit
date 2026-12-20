//! Receiver-specialized checked call contracts for core polymorphic operations
//! that are not yet fully expressed by trait associated-type schemas alone.

use std::sync::Arc;

use crate::calcit::{self, Calcit, CalcitList, CalcitProc, CalcitTypeAnnotation};

use super::{
  super::{
    ScopeTypes,
    type_checking::{callback_tail_tuple, carry_callback_slot_features, is_direct_struct_receiver},
    type_inference::{join_return_types, resolve_struct_field_type, resolve_type_value},
  },
  CheckedCallContract, CheckedCallLowering,
  callbacks::{callback_result_evidence, callback_return_type, mapper_output_type},
  field_type_has_unbound_struct_var, fn_type, has_core_trait_impl, is_syntax_member, resolve_concrete_type, type_var,
};

pub(crate) fn checked_call_contract_arity(fn_ns: &str, fn_def: &str) -> Option<usize> {
  if fn_ns != calcit::CORE_NS {
    return None;
  }
  match fn_def {
    "map" | "map-indexed" | "map-list-kv" | "result:map" => Some(2),
    "option:fold" | "update" | "assoc" | "zip-with" => Some(3),
    _ => None,
  }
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
    contract.expected_types = Some(carry_callback_slot_features(&declared.arg_types, expected));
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

  let receiver_type = resolve_concrete_type(args.first()?, scope_types).or_else(|| {
    (fn_def == "option:fold")
      .then(|| resolve_option_fold_receiver(args.first()?, scope_types))
      .flatten()
  })?;

  if fn_def == "zip-with" {
    return zip_with_contract(receiver_type, args, scope_types);
  }

  // Collection operations see a homogeneous tuple as `List T`. A heterogeneous
  // tuple has no element type, so the receiver must be a List it cannot prove.
  // A named tuple alias reads like its inline tuple; nominal Enum / Struct
  // names keep their own contract.
  let expanded_tuple = CalcitTypeAnnotation::expand_schema_alias(&receiver_type);
  let receiver_type = if matches!(expanded_tuple.as_ref(), T::Tuple(_)) {
    expanded_tuple
  } else {
    receiver_type
  };
  // `map-indexed` keeps the length of a homogeneous tuple: every slot
  // gets the callback's output type (F3).
  let mut homogeneous_tuple_len = None;
  let receiver_type = match receiver_type.as_ref() {
    T::Tuple(slots) => match T::homogeneous_tuple_item(slots) {
      Some(item) => {
        homogeneous_tuple_len = Some(slots.len());
        Arc::new(T::List(item.clone()))
      }
      None => {
        let mut expected_types = vec![Arc::new(T::List(calcit::DYNAMIC_TYPE.clone()))];
        expected_types.resize(required_arity, calcit::DYNAMIC_TYPE.clone());
        return Some(CheckedCallContract::checked(expected_types, calcit::DYNAMIC_TYPE.clone()));
      }
    },
    _ => receiver_type,
  };

  if fn_def == "result:map" {
    return result_map_contract(receiver_type, args, scope_types);
  }

  match (fn_def, receiver_type.as_ref()) {
    ("option:fold", T::TypeRef(_, type_args) | T::Enum(_, type_args))
      if receiver_type.is_option_type()
        || matches!(receiver_type.as_ref(), T::Enum(definition, args)
          if args.len() == 1 && definition.definition_ref().is_some_and(|name| name.as_ref() == "calcit.core/Option")) =>
    {
      option_fold_contract(receiver_type.clone(), type_args.first()?.clone(), args, scope_types)
    }
    // Plain structs do not implement `Associable` generically (because a generic
    // `Value = Dynamic` contract would allow unsound writes to typed fields),
    // so direct `assoc` on plain structs is checked here against the declared
    // field type. Custom structs with an explicit `Associable` impl use their
    // own trait associated types.
    ("assoc", receiver)
      if (is_direct_struct_receiver(receiver) && !has_core_trait_impl(receiver, "calcit.core/Associable"))
        || receiver.open_family_name() == Some("AnyStruct") =>
    {
      struct_assoc_contract(receiver_type, args)
    }
    // Empty `Map Never Never` has no key/value evidence yet; infer the new
    // map's key and value types from the inserted entry instead of projecting
    // `Associable::Key` / `Associable::Value` to `Never`.
    ("assoc", T::Map(key_type, value_type)) if matches!(key_type.as_ref(), T::Never) || matches!(value_type.as_ref(), T::Never) => {
      empty_map_assoc_contract(receiver_type.clone(), key_type, value_type, args, scope_types)
    }
    // A known Struct field gives the updater its declared type, so the
    // callback is checked as `Field -> Field` like a Map value (#2647).
    // Plain structs do not implement `Updatable` generically; missing fields
    // only accept callbacks returning `Never` (e.g. `(fn (_) (raise ...))`).
    // Custom structs with an explicit `Updatable` impl use their own trait associated types.
    ("update", receiver) if is_direct_struct_receiver(receiver) && !has_core_trait_impl(receiver, "calcit.core/Updatable") => {
      struct_update_contract(receiver_type, args)
    }
    ("map-indexed", T::List(item_type)) if !is_syntax_member(item_type) => {
      map_indexed_contract(receiver_type.clone(), item_type, homogeneous_tuple_len, args, scope_types)
    }
    ("map", T::Map(key_type, value_type)) => map_entry_contract(receiver_type.clone(), key_type, value_type, args, scope_types),
    ("map-list-kv", T::Map(key_type, value_type)) => {
      map_list_kv_contract(receiver_type.clone(), key_type, value_type, args, scope_types)
    }
    _ => None,
  }
}

/// The lowered `Option :some payload` keeps the payload after the enum
/// reference and tag; the not-yet-lowered call carries it right after the tag.
fn resolve_option_fold_receiver(receiver: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let Calcit::List(items) = receiver else { return None };
  let is_option_import = |item: Option<&Calcit>| matches!(item, Some(Calcit::Import(import)) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "Option");
  let is_some_tag = |item: Option<&Calcit>| matches!(item, Some(Calcit::Tag(variant)) if variant.ref_str() == "some");
  let payload_index = if matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew)))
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
  Some(CalcitTypeAnnotation::core_option_type(payload))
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
  let right_type = resolve_concrete_type(args.get(1)?, scope_types)?;
  let (left_item, left_len) = zip_with_input(&left_type)?;
  let (right_item, right_len) = zip_with_input(&right_type)?;
  let inputs = [left_item.clone(), right_item.clone()];
  let output_type = mapper_output_type(args.get(2)?, scope_types, &inputs, "ZipOutput");
  let return_type = T::homogeneous_tuple_map_return("zip-with", &[left_len, right_len], &output_type, true)
    .unwrap_or_else(|| Arc::new(T::List(output_type.clone())));
  Some(CheckedCallContract::checked(
    vec![
      Arc::new(T::List(left_item.clone())),
      Arc::new(T::List(right_item.clone())),
      fn_type(vec![left_item, right_item], output_type),
    ],
    return_type,
  ))
}

fn result_map_contract(
  receiver_type: Arc<CalcitTypeAnnotation>,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<CheckedCallContract> {
  let (input_type, error_type) = receiver_type.core_result_payloads()?;
  let (input_type, error_type) = (input_type.clone(), error_type.clone());
  let output_type =
    callback_return_type(args.get(1)?, scope_types, std::slice::from_ref(&input_type)).unwrap_or_else(|| type_var("ResultMapOutput"));
  Some(CheckedCallContract::checked(
    vec![receiver_type, fn_type(vec![input_type], output_type.clone())],
    CalcitTypeAnnotation::core_result_type(output_type, error_type),
  ))
}

fn option_fold_contract(
  receiver_type: Arc<CalcitTypeAnnotation>,
  input_type: Arc<CalcitTypeAnnotation>,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<CheckedCallContract> {
  let absent_type = callback_result_evidence(args.get(1)?, scope_types, &[], true);
  let present_type = callback_result_evidence(args.get(2)?, scope_types, std::slice::from_ref(&input_type), true);
  let output_type = match (absent_type, present_type) {
    (Some(absent), Some(present)) => join_return_types(absent.clone(), present).unwrap_or(absent),
    // A partial result is a lower constraint, not the other callback's
    // declaration. Wait for both independently inferred outputs before
    // checking a shared result, including in compatibility mode.
    _ => type_var("OptionFoldOutput"),
  };
  Some(CheckedCallContract::checked(
    vec![
      receiver_type,
      fn_type(vec![], output_type.clone()),
      fn_type(vec![input_type], output_type.clone()),
    ],
    output_type,
  ))
}

fn struct_assoc_contract(receiver_type: Arc<CalcitTypeAnnotation>, args: &CalcitList) -> Option<CheckedCallContract> {
  use CalcitTypeAnnotation as T;
  let key_arg = args.get(1)?;
  let key_expected = match key_arg {
    Calcit::Tag(_) => Arc::new(T::Tag),
    Calcit::Str(_) => Arc::new(T::String),
    _ => calcit::DYNAMIC_TYPE.clone(),
  };
  let field_name = match key_arg {
    Calcit::Tag(tag) => Some(tag.ref_str()),
    Calcit::Str(text) => Some(text.as_ref()),
    Calcit::Symbol { sym, .. } => Some(sym.as_ref()),
    _ => None,
  };
  let value_expected = if is_direct_struct_receiver(receiver_type.as_ref())
    && let Some(field_name) = field_name
    && let Some(field_type) = resolve_struct_field_type(receiver_type.as_ref(), field_name)
    && !field_type_has_unbound_struct_var(&field_type, receiver_type.as_ref())
  {
    field_type
  } else {
    calcit::DYNAMIC_TYPE.clone()
  };
  Some(CheckedCallContract::checked(
    vec![receiver_type.clone(), key_expected, value_expected],
    receiver_type,
  ))
}

fn empty_map_assoc_contract(
  receiver_type: Arc<CalcitTypeAnnotation>,
  key_type: &Arc<CalcitTypeAnnotation>,
  value_type: &Arc<CalcitTypeAnnotation>,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<CheckedCallContract> {
  use CalcitTypeAnnotation as T;
  let actual_key = if matches!(key_type.as_ref(), T::Never) {
    resolve_concrete_type(args.get(1)?, scope_types).unwrap_or_else(|| type_var("AssocKey"))
  } else {
    key_type.clone()
  };
  let actual_val = if matches!(value_type.as_ref(), T::Never) {
    resolve_concrete_type(args.get(2)?, scope_types).unwrap_or_else(|| type_var("AssocValue"))
  } else {
    value_type.clone()
  };
  Some(CheckedCallContract::checked(
    vec![receiver_type, actual_key.clone(), actual_val.clone()],
    Arc::new(T::Map(actual_key, actual_val)),
  ))
}

fn struct_update_contract(receiver_type: Arc<CalcitTypeAnnotation>, args: &CalcitList) -> Option<CheckedCallContract> {
  use CalcitTypeAnnotation as T;
  let key_arg = args.get(1)?;
  let callback_expected = match key_arg {
    Calcit::Tag(tag) => match resolve_struct_field_type(receiver_type.as_ref(), tag.ref_str()) {
      Some(field_type) => {
        // A field typed by an uninstantiated parameter of the Struct itself
        // stays on the existing check; a callback must not get to choose that
        // parameter. Caller-bound generics applied to the receiver are rigid.
        if field_type_has_unbound_struct_var(&field_type, receiver_type.as_ref()) {
          return None;
        }
        fn_type(vec![field_type.clone()], field_type)
      }
      None => fn_type(vec![Arc::new(T::Never)], Arc::new(T::Never)),
    },
    _ => fn_type(vec![calcit::DYNAMIC_TYPE.clone()], calcit::DYNAMIC_TYPE.clone()),
  };
  Some(CheckedCallContract::checked(
    vec![receiver_type.clone(), Arc::new(T::Tag), callback_expected],
    receiver_type,
  ))
}

fn map_indexed_contract(
  receiver_type: Arc<CalcitTypeAnnotation>,
  item_type: &Arc<CalcitTypeAnnotation>,
  homogeneous_tuple_len: Option<usize>,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<CheckedCallContract> {
  use CalcitTypeAnnotation as T;
  let output_type = mapper_output_type(
    args.get(1)?,
    scope_types,
    &[Arc::new(T::Number), item_type.clone()],
    "MapIndexedOutput",
  );
  let return_type = T::homogeneous_tuple_map_return("map-indexed", &[homogeneous_tuple_len], &output_type, true)
    .unwrap_or_else(|| Arc::new(T::List(output_type.clone())));
  Some(CheckedCallContract::checked(
    vec![receiver_type, fn_type(vec![Arc::new(T::Number), item_type.clone()], output_type)],
    return_type,
  ))
}

fn map_entry_contract(
  receiver_type: Arc<CalcitTypeAnnotation>,
  key_type: &Arc<CalcitTypeAnnotation>,
  value_type: &Arc<CalcitTypeAnnotation>,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<CheckedCallContract> {
  use CalcitTypeAnnotation as T;
  // Entries arrive as `Tuple K V` and the callback returns `Tuple K2 V2` (#2561).
  let pair_type = Arc::new(T::Tuple(Arc::new(vec![key_type.clone(), value_type.clone()])));
  let callback = args.get(1)?;
  let open_output = Arc::new(T::Tuple(Arc::new(vec![type_var("K2"), type_var("V2")])));
  let output_type = mapper_output_type(callback, scope_types, std::slice::from_ref(&pair_type), "MapOutput");
  let output_type = match output_type.as_ref() {
    T::Tuple(slots) if slots.len() == 2 => output_type,
    _ => callback_tail_tuple(callback, &open_output, scope_types).unwrap_or(open_output),
  };
  let return_type = match output_type.as_ref() {
    T::Tuple(slots) if slots.len() == 2 && !output_type.contains_type_var() => Arc::new(T::Map(slots[0].clone(), slots[1].clone())),
    _ => Arc::new(T::Map(calcit::DYNAMIC_TYPE.clone(), calcit::DYNAMIC_TYPE.clone())),
  };
  Some(
    CheckedCallContract::checked(vec![receiver_type, fn_type(vec![pair_type], output_type)], return_type)
      .with_lowering(CheckedCallLowering::CoreDef("&map:map")),
  )
}

fn map_list_kv_contract(
  receiver_type: Arc<CalcitTypeAnnotation>,
  key_type: &Arc<CalcitTypeAnnotation>,
  value_type: &Arc<CalcitTypeAnnotation>,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<CheckedCallContract> {
  use CalcitTypeAnnotation as T;
  let output_type = mapper_output_type(args.get(1)?, scope_types, &[key_type.clone(), value_type.clone()], "MapListOutput");
  Some(CheckedCallContract::checked(
    vec![
      receiver_type,
      fn_type(vec![key_type.clone(), value_type.clone()], output_type.clone()),
    ],
    Arc::new(T::List(output_type)),
  ))
}
