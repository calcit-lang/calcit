use std::collections::HashMap;
use std::sync::Arc;

use crate::{
  calcit::{self, Calcit, CalcitList, CalcitProc, CalcitSyntax, CalcitTypeAnnotation},
  program,
};

use super::super::{ScopeTypes, resolve_namespace_type_refs_for_body, tag_annotation};
use super::*;

/// Infer the return type of a built-in proc call expression.
///
/// Extracted from the large `Calcit::Proc` arm of `infer_type_from_expr` for clarity.
pub(super) fn infer_proc_call_return_type(
  proc: &CalcitProc,
  xs: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Some(updated) = infer_collection_growth(proc, xs, scope_types) {
    return Some(updated);
  }
  if matches!(proc, CalcitProc::NativeFsReadDir)
    && let Some(result) = infer_directory_result(xs, scope_types)
  {
    return Some(result);
  }
  if matches!(proc, CalcitProc::GetEnv)
    && xs.len() == 2
    && let Some(name_type) = xs.get(1).and_then(|name| resolve_type_value(name, scope_types))
    && name_type.is_proven_for(&CalcitTypeAnnotation::String)
  {
    return Some(CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::String)));
  }
  if matches!(proc, CalcitProc::NativeTraitCall)
    && let Some(signature) = lowered_trait_method_signature(xs, scope_types)
  {
    return Some(infer_typed_method_result(&signature, xs.iter().skip(3), scope_types));
  }
  if matches!(proc, CalcitProc::NativeEnumDefinition)
    && let Some(receiver) = xs.get(1).and_then(|value| resolve_type_value(value, scope_types))
    && !matches!(receiver.as_ref(), CalcitTypeAnnotation::Nullable(..))
    && let Some(definition) = receiver.resolve_to_enum()
  {
    // A proven nominal value always carries its definition, so the payload is
    // that exact EnumDef. Anonymous inputs retain the open `Option<EnumDef>` contract.
    return Some(CalcitTypeAnnotation::core_option_type(Arc::new(CalcitTypeAnnotation::EnumDef(
      Arc::new(definition),
    ))));
  }
  if matches!(proc, CalcitProc::NativeTraitNew)
    && let Some(trait_def) = infer_trait_value(xs, scope_types)
  {
    return Some(Arc::new(CalcitTypeAnnotation::TraitDef(Arc::new(trait_def))));
  }
  if matches!(proc, CalcitProc::NativeImplNew)
    && let Some(impl_def) = infer_impl_value(xs, scope_types)
  {
    return Some(Arc::new(CalcitTypeAnnotation::ImplDef(Arc::new(impl_def))));
  }
  if matches!(proc, CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits)
    && let Some(inferred) = infer_impl_attachment_type(xs, scope_types)
  {
    return Some(inferred);
  }
  if matches!(proc, CalcitProc::List) {
    // A heterogeneous literal stays an open List; it becomes a tuple only
    // where a `Tuple` type is expected and checks position by position.
    return Some(Arc::new(CalcitTypeAnnotation::List(infer_homogeneous_type(
      xs.iter().skip(1),
      scope_types,
    ))));
  }
  if matches!(proc, CalcitProc::Set) {
    return Some(Arc::new(CalcitTypeAnnotation::Set(infer_homogeneous_type(
      xs.iter().skip(1),
      scope_types,
    ))));
  }
  if matches!(proc, CalcitProc::NativeMap) {
    let args = xs.iter().skip(1).collect::<Vec<_>>();
    if args.len() % 2 != 0 {
      return Some(Arc::new(CalcitTypeAnnotation::Map(
        calcit::DYNAMIC_TYPE.clone(),
        calcit::DYNAMIC_TYPE.clone(),
      )));
    }
    return Some(Arc::new(CalcitTypeAnnotation::Map(
      infer_homogeneous_type(args.iter().step_by(2).copied(), scope_types),
      infer_homogeneous_type(args.iter().skip(1).step_by(2).copied(), scope_types),
    )));
  }
  if matches!(proc, CalcitProc::Ref)
    && let Some(initial_value) = xs.get(1)
    && let Some(initial_type) = resolve_type_value(initial_value, scope_types)
  {
    return Some(Arc::new(CalcitTypeAnnotation::Ref(initial_type, calcit::FnOpenReasonNote(None))));
  }
  if matches!(proc, CalcitProc::NativeListFoldlShortcut)
    && let Some(return_type) = infer_shortcut_fold_return(xs, scope_types)
  {
    return Some(return_type);
  }
  if matches!(proc, CalcitProc::Foldl | CalcitProc::NativeListFoldl | CalcitProc::NativeMapFoldKv) {
    // Return proof and callback preprocessing share the same input contract.
    if let Some(reducer_type) = xs.get(3).and_then(|reducer| resolve_type_value(reducer, scope_types))
      && matches!(reducer_type.as_ref(), CalcitTypeAnnotation::Fn(_))
      && let Some(expected) = super::super::type_checking::specialize_collection_fold_expected_types(
        &xs.drop_left(),
        scope_types,
        &proc.get_type_signature()?.arg_types,
      )
      && reducer_type.as_ref().is_proven_for(&expected[2])
    {
      return Some(expected[1].clone());
    }
    if matches!(proc, CalcitProc::Foldl | CalcitProc::NativeListFoldl) {
      // The seed alone cannot prove the result of an opaque reducer.
      return Some(crate::calcit::DYNAMIC_TYPE.clone());
    }
  }
  // A literal tuple index reads that slot's type, as `let[]` does after expansion.
  // A computed index, as in generated `get` / `last` reads, can only see a
  // homogeneous tuple's shared element type.
  if matches!(proc, CalcitProc::NativeListNth)
    && let (Some(receiver), Some(index)) = (xs.get(1), xs.get(2))
    && let Some(receiver_type) = resolve_type_value(receiver, scope_types)
    && let receiver_type = CalcitTypeAnnotation::expand_schema_alias(&receiver_type)
    && let CalcitTypeAnnotation::Tuple(slots) = receiver_type.as_ref()
  {
    return match tuple_literal_index(index, slots.len()) {
      Ok(index) => Some(slots[index].clone()),
      Err(_) => CalcitTypeAnnotation::homogeneous_tuple_item(slots).cloned(),
    };
  }
  // `&list:nth` retains its unchecked payload type for guarded core macro
  // expansion. Unlike it, `&list:first` / `&list:last` return nominal
  // `Option<T>` and must expose that absence to callers.
  if matches!(
    proc,
    CalcitProc::NativeListNth | CalcitProc::NativeListFirst | CalcitProc::NativeListLast
  ) && let Some(first_arg) = xs.get(1)
    && let Some(type_value) = resolve_type_value(first_arg, scope_types)
    && let CalcitTypeAnnotation::List(element_type) = type_value.as_ref()
  {
    return Some(if matches!(proc, CalcitProc::NativeListFirst | CalcitProc::NativeListLast) {
      CalcitTypeAnnotation::core_option_type(element_type.clone())
    } else {
      element_type.clone()
    });
  }
  // An empty map literal gives the generic signature no evidence for `V`, so
  // read the receiver's value type directly: `(&map:get (&{}) k)` stays
  // `Option<Never>`, as the public `get` contract already reports.
  if matches!(proc, CalcitProc::NativeMapGet)
    && let Some(first_arg) = xs.get(1)
    && let Some(type_value) = resolve_type_value(first_arg, scope_types)
    && let CalcitTypeAnnotation::Map(_key_type, val_type) = type_value.as_ref()
  {
    return Some(CalcitTypeAnnotation::core_option_type(val_type.clone()));
  }
  if matches!(proc, CalcitProc::NativeMapDissoc | CalcitProc::NativeMapDiffNew)
    && let Some(first_arg) = xs.get(1)
    && let Some(type_value) = resolve_type_value(first_arg, scope_types)
    && let CalcitTypeAnnotation::Map(_, _) = type_value.as_ref()
  {
    return Some(type_value.clone());
  }
  // Map entries are two-item lists at runtime, so a known `Map K V` yields
  // `Tuple K V` entries; an unknown receiver keeps open two-item lists.
  if matches!(proc, CalcitProc::NativeMapToList | CalcitProc::ToPairs) {
    let entry = match xs.get(1).and_then(|first_arg| resolve_type_value(first_arg, scope_types)) {
      Some(type_value) => match type_value.as_ref() {
        CalcitTypeAnnotation::Map(key, value) => Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![key.clone(), value.clone()]))),
        _ => Arc::new(CalcitTypeAnnotation::List(calcit::DYNAMIC_TYPE.clone())),
      },
      None => Arc::new(CalcitTypeAnnotation::List(calcit::DYNAMIC_TYPE.clone())),
    };
    return Some(Arc::new(if matches!(proc, CalcitProc::ToPairs) {
      CalcitTypeAnnotation::Set(entry)
    } else {
      CalcitTypeAnnotation::List(entry)
    }));
  }
  if matches!(
    proc,
    CalcitProc::NativeExclude | CalcitProc::NativeDifference | CalcitProc::NativeSetIntersection
  ) && let Some(first_arg) = xs.get(1)
    && let Some(type_value) = resolve_type_value(first_arg, scope_types)
    && let CalcitTypeAnnotation::Set(_) = type_value.as_ref()
  {
    return Some(type_value.clone());
  }
  if matches!(proc, CalcitProc::NativeNamedEnumNew)
    && let Some(tuple_type) = infer_enum_annotation(xs, scope_types)
  {
    return Some(tuple_type);
  }
  if matches!(proc, CalcitProc::NativeStructNew)
    && let Some(struct_type) = infer_struct_literal_type(xs)
  {
    return Some(struct_type);
  }
  if matches!(proc, CalcitProc::NativeEnumNew)
    && let Some(enum_type) = infer_enum_literal_type(xs)
  {
    return Some(enum_type);
  }
  if matches!(proc, CalcitProc::NativeStruct)
    && let Some(struct_type) = infer_struct_value_literal_type(xs, scope_types)
  {
    return Some(struct_type);
  }
  if matches!(proc, CalcitProc::NativeStructFromMap)
    && let Some(struct_value) = xs.get(1).and_then(|definition| resolve_struct_value(definition, scope_types))
  {
    return Some(Arc::new(CalcitTypeAnnotation::struct_type(struct_value.struct_ref)));
  }
  if matches!(proc, CalcitProc::NativeLooseStruct) {
    return Some(tag_annotation("struct"));
  }
  if matches!(proc, CalcitProc::NativeStructGet)
    && let Some(field_type) = infer_struct_get_type(xs, scope_types)
  {
    return Some(field_type);
  }
  if matches!(proc, CalcitProc::NativeStructNth)
    && let Some(field_type) = infer_struct_nth_type(xs, scope_types)
  {
    return Some(field_type);
  }
  if matches!(
    proc,
    CalcitProc::NativeStructAssoc | CalcitProc::NativeStructAssocAt | CalcitProc::NativeStructWith | CalcitProc::NativeStructWithAt
  ) && let Some(record_arg) = xs.get(1)
    && let Some(record_type) = resolve_type_value(record_arg, scope_types)
    && record_type.resolve_to_struct().is_some()
  {
    return Some(record_type);
  }
  if matches!(proc, CalcitProc::NativeStructTryWith)
    && let Some(record_arg) = xs.get(1)
    && let Some(record_type) = resolve_type_value(record_arg, scope_types)
  {
    return Some(CalcitTypeAnnotation::core_result_type(
      record_type,
      Arc::new(CalcitTypeAnnotation::String),
    ));
  }
  // Substitute the type variables that the argument evidence proves, so a
  // generic result such as `Set<K>` keeps the key type of its receiver.
  proc.get_type_signature().map(|type_sig| {
    if !type_sig.return_type.contains_type_var() {
      return type_sig.return_type.clone();
    }
    let annotation = CalcitTypeAnnotation::from_proc_parts(type_sig.arg_types.clone(), type_sig.return_type.clone(), proc.arity());
    let signature = annotation.as_function().expect("proc parts form a callable signature");
    resolve_generic_return_type_parts(
      &signature.generics,
      &signature.arg_types,
      signature.rest_type.as_ref(),
      &signature.return_type,
      xs.iter().skip(1),
      scope_types,
    )
    .unwrap_or_else(|| type_sig.return_type.clone())
  })
}

/// The host constructs one String field per child, then returns either that
/// nominal list or a String error through the supplied enum definition.
/// Infer those constructor relations from metadata, never from the caller's
/// declared return type or the intrinsic's otherwise unbound result variable.
pub(super) fn infer_directory_result(xs: &CalcitList, scope: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  use CalcitTypeAnnotation as T;
  if !(5..=6).contains(&xs.len()) {
    return None;
  }
  let result = resolve_type_value(xs.get(1)?, scope)?;
  let path = resolve_type_value(xs.get(2)?, scope)?;
  let (T::EnumDef(result), T::StructDef(path)) = (result.as_ref(), path.as_ref()) else {
    return None;
  };
  if path.fields.len() != 1 || !path.where_bounds.is_empty() || !result.where_bounds().is_empty() {
    return None;
  }
  let text = Arc::new(T::String);
  let mut bindings = HashMap::new();
  let prototype = T::struct_type(path.clone());
  let field = resolve_struct_field_type_by_index(&prototype, 0)?;
  if !text.prove_with_bindings(field.as_ref(), &mut bindings).is_proven() {
    return None;
  }
  let path_args = path
    .generics
    .iter()
    .map(|name| bindings.get(name).cloned())
    .collect::<Option<Vec<_>>>()?;
  let children = Arc::new(T::List(Arc::new(T::Struct(path.clone(), Arc::new(path_args)))));
  bindings.clear();
  for (tag, actual) in [("ok", children), ("err", text)] {
    let variant = result.find_variant_by_name(tag)?;
    let [payload] = variant.payload_types() else { return None };
    let payload = match result.definition_ref().and_then(|name| name.rsplit_once('/')) {
      Some((ns, _)) => resolve_namespace_type_refs_for_body(payload.clone(), ns),
      None => payload.clone(),
    };
    if !actual.prove_with_bindings(&payload, &mut bindings).is_proven() {
      return None;
    }
  }
  let args = result
    .generics()
    .iter()
    .map(|name| bindings.get(name).cloned())
    .collect::<Option<Vec<_>>>()?;
  Some(Arc::new(T::Enum(result.clone(), Arc::new(args))))
}

/// Immutable insertions combine old and new member evidence. In particular,
/// preserving an empty receiver's Never would falsely prove arbitrary payloads.
pub(super) fn infer_collection_growth(proc: &CalcitProc, xs: &CalcitList, scope: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  use CalcitProc as P;
  use CalcitTypeAnnotation as T;
  if !matches!(
    proc,
    P::NativeMapAssoc
      | P::Append
      | P::Prepend
      | P::NativeListAppend
      | P::NativeListPrepend
      | P::NativeListAssoc
      | P::NativeListAssocBefore
      | P::NativeListAssocAfter
      | P::NativeListConcat
      | P::NativeMerge
      | P::NativeInclude
      | P::NativeUnion
  ) {
    return None;
  }
  let receiver = resolve_type_value(xs.get(1)?, scope)?;
  let join = |left: Arc<T>, right: Arc<T>| join_return_types(left, right).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
  let actual = |value: &Calcit| resolve_type_value(value, scope).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
  match (proc, receiver.as_ref()) {
    (P::NativeMapAssoc, T::Map(key, value)) => {
      let (mut key, mut value) = (key.clone(), value.clone());
      for (index, member) in xs.iter().skip(2).enumerate() {
        if index % 2 == 0 {
          key = join(key, actual(member));
        } else {
          value = join(value, actual(member));
        }
      }
      Some(Arc::new(T::Map(key, value)))
    }
    (P::NativeMerge, T::Map(key, value)) => {
      let (mut key, mut value) = (key.clone(), value.clone());
      for other in xs.iter().skip(2) {
        let other = actual(other);
        let T::Map(other_key, other_value) = other.as_ref() else {
          return None;
        };
        key = join(key, other_key.clone());
        value = join(value, other_value.clone());
      }
      Some(Arc::new(T::Map(key, value)))
    }
    (
      P::Append
      | P::Prepend
      | P::NativeListAppend
      | P::NativeListPrepend
      | P::NativeListAssoc
      | P::NativeListAssocBefore
      | P::NativeListAssocAfter
      | P::NativeListConcat,
      T::Tuple(slots),
    ) if T::homogeneous_tuple_item(slots).is_some() => {
      let mut member = T::homogeneous_tuple_item(slots)?.clone();
      let start = if matches!(proc, P::NativeListAssoc | P::NativeListAssocBefore | P::NativeListAssocAfter) {
        3
      } else {
        2
      };
      for item in xs.iter().skip(start) {
        let mut inserted = actual(item);
        if matches!(proc, P::NativeListConcat) {
          let T::List(inner) = inserted.as_ref() else { return None };
          inserted = inner.clone();
        }
        member = join(member, inserted);
      }
      Some(Arc::new(T::List(member)))
    }
    (
      P::Append
      | P::Prepend
      | P::NativeListAppend
      | P::NativeListPrepend
      | P::NativeListAssoc
      | P::NativeListAssocBefore
      | P::NativeListAssocAfter
      | P::NativeListConcat,
      T::List(member),
    ) => {
      let mut member = member.clone();
      let start = if matches!(proc, P::NativeListAssoc | P::NativeListAssocBefore | P::NativeListAssocAfter) {
        3
      } else {
        2
      };
      for item in xs.iter().skip(start) {
        let mut inserted = actual(item);
        if matches!(proc, P::NativeListConcat) {
          let T::List(inner) = inserted.as_ref() else { return None };
          inserted = inner.clone();
        }
        member = join(member, inserted);
      }
      Some(Arc::new(T::List(member)))
    }
    (P::NativeInclude | P::NativeUnion, T::Set(member)) => {
      let mut member = member.clone();
      for item in xs.iter().skip(2) {
        let mut inserted = actual(item);
        if matches!(proc, P::NativeUnion) {
          let T::Set(inner) = inserted.as_ref() else { return None };
          inserted = inner.clone();
        }
        member = join(member, inserted);
      }
      Some(Arc::new(T::Set(member)))
    }
    _ => None,
  }
}

/// The position a tuple read selects. Tuple slots have independent types, so
/// the index must be a literal within the tuple's arity.
pub(crate) fn tuple_literal_index(index: &Calcit, arity: usize) -> Result<usize, String> {
  match index {
    Calcit::Number(n) if n.fract() == 0.0 && *n >= 0.0 && (*n as usize) < arity => Ok(*n as usize),
    Calcit::Number(n) => Err(format!("index {n} is out of range for a tuple of {arity} element(s)")),
    _ => Err(String::from(
      "a tuple index must be a literal number; use `let[]` to read every position, or treat a homogeneous tuple as `List T` for computed indexes",
    )),
  }
}

// ---------------------------------------------------------------------------
// Specialised inference helpers
// ---------------------------------------------------------------------------

/// Anonymous enum schemas do not describe their control/payload slots. Inspect
/// the actual reducer implementation instead of trusting a declared Enum return.
pub(super) fn shortcut_payload_is_proven(expr: &Calcit, accumulator: &Arc<CalcitTypeAnnotation>, scope_types: &ScopeTypes) -> bool {
  let Calcit::List(items) = expr else { return false };
  match items.first() {
    Some(Calcit::Proc(CalcitProc::NativeEnum)) if items.len() == 3 => {
      items
        .get(1)
        .and_then(|control| resolve_type_value(control, scope_types))
        .is_some_and(|control| control.is_proven_for(&CalcitTypeAnnotation::Bool))
        && items
          .get(2)
          .and_then(|payload| resolve_type_value(payload, scope_types))
          .is_some_and(|payload| {
            scope_types
              .call_type_proof(&[], std::slice::from_ref(accumulator), std::slice::from_ref(&payload))
              .prove(&payload, accumulator)
              .is_proven()
          })
    }
    Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => items
      .get(items.len().saturating_sub(1))
      .is_some_and(|tail| shortcut_payload_is_proven(tail, accumulator, &core_let_scope(items, scope_types))),
    Some(Calcit::Syntax(CalcitSyntax::If, _)) if items.len() == 4 => [items.get(2), items.get(3)].into_iter().all(|branch| {
      branch
        .is_some_and(|branch| expression_definitely_diverges(branch) || shortcut_payload_is_proven(branch, accumulator, scope_types))
    }),
    Some(Calcit::Syntax(CalcitSyntax::Match, _)) => preprocessed_match_branches(items).is_some_and(|branches| {
      !branches.is_empty()
        && branches.into_iter().all(|(pattern, branch)| {
          let mut branch_scope = scope_types.clone();
          bind_pattern_scope(pattern, &mut branch_scope);
          expression_definitely_diverges(branch) || shortcut_payload_is_proven(branch, accumulator, &branch_scope)
        })
    }),
    _ => false,
  }
}

/// Prove a shortcut fold result from its concrete accumulator, default and reducer.
/// Every reachable reducer result must have a Bool control and a proven payload;
/// unavailable source or open evidence leaves the result unproven, not narrowed.
pub(super) fn infer_shortcut_fold_return(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() != 5 {
    return None;
  }
  let args = xs.drop_left();
  let expected =
    super::super::type_checking::specialize_collection_fold_expected_types(&args, scope_types, &vec![calcit::DYNAMIC_TYPE.clone(); 4])?;
  let accumulator = expected.get(1)?.clone();
  let default = resolve_type_value(xs.get(3)?, scope_types)?;
  let proven = |actual: &Arc<CalcitTypeAnnotation>, expected: &Arc<CalcitTypeAnnotation>| {
    scope_types
      .call_type_proof(&[], std::slice::from_ref(expected), std::slice::from_ref(actual))
      .prove(actual, expected)
      .is_proven()
  };
  if !proven(&default, &accumulator) || super::super::contains_dynamic_type(&accumulator) {
    return None;
  }
  let reducer = xs.get(4)?;
  // Use compiled source only: resolving a runtime thunk here could re-enter
  // preprocessing, and open callable metadata cannot prove enum slot values.
  let owned;
  let mut reducer_scope = scope_types.clone();
  let reducer = if let Calcit::Import(import) = reducer {
    reducer_scope.clear();
    owned = program::lookup_compiled_def(&import.ns, &import.def)?.preprocessed_code;
    &owned
  } else {
    reducer
  };
  let Calcit::List(body) = reducer else { return None };
  if !matches!(body.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) {
    return None;
  }
  let (arg_types, rest) = infer_preprocessed_function_parameters(body.get(2));
  if rest.is_some() || arg_types.len() != 2 {
    return None;
  }
  bind_pattern_scope(body.get(2)?, &mut reducer_scope);
  let signature = Arc::new(CalcitTypeAnnotation::from_function_parts(arg_types, calcit::DYNAMIC_TYPE.clone()));
  if !proven(&signature, expected.get(3)?) {
    return None;
  }
  let annotation = infer_preprocessed_function_type(body);
  if annotation.resolve_to_fn().is_some_and(|signature| signature.is_async_invocation()) {
    return None;
  }
  let tail = body
    .iter()
    .skip(3)
    .filter(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
    .last()?;
  shortcut_payload_is_proven(tail, &accumulator, &reducer_scope).then_some(accumulator)
}
