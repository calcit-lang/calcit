use std::collections::HashMap;
use std::sync::Arc;

use crate::calcit::NullableOrigin;
use crate::{
  builtins,
  calcit::{
    self, Calcit, CalcitEnumDef, CalcitImpl, CalcitImport, CalcitList, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, SchemaKind,
  },
  program,
};

use super::super::{ScopeTypes, resolve_program_trait_refs_for_body, trait_is_external_object};
use super::*;

// ---------------------------------------------------------------------------
// If-branch type merging
// ---------------------------------------------------------------------------

pub(super) fn same_impl_entry(left: &Arc<CalcitImpl>, right: &Arc<CalcitImpl>) -> bool {
  if let (Some(left_origin), Some(right_origin)) = (left.origin(), right.origin()) {
    return same_static_trait_origin(left_origin, right_origin);
  }
  if left.origin().is_some() || right.origin().is_some() {
    return false;
  }
  Arc::ptr_eq(left, right) || left == right
}

pub(crate) fn impl_tables_match(left: &[Arc<CalcitImpl>], right: &[Arc<CalcitImpl>]) -> bool {
  left
    .iter()
    .all(|item| right.iter().any(|candidate| same_impl_entry(item, candidate)))
    && right
      .iter()
      .all(|item| left.iter().any(|candidate| same_impl_entry(item, candidate)))
}

pub(super) fn intersect_impls(left: &[Arc<CalcitImpl>], right: &[Arc<CalcitImpl>]) -> Vec<Arc<CalcitImpl>> {
  left
    .iter()
    .filter(|item| right.iter().any(|candidate| same_impl_entry(item, candidate)))
    .cloned()
    .collect()
}

pub(crate) fn annotation_impls(ty: &CalcitTypeAnnotation) -> Option<Vec<Arc<CalcitImpl>>> {
  match ty {
    CalcitTypeAnnotation::StructDef(definition) | CalcitTypeAnnotation::Struct(definition, _) => Some(definition.impls.clone()),
    CalcitTypeAnnotation::EnumDef(definition) | CalcitTypeAnnotation::Enum(definition, _) => Some(definition.impls().to_vec()),
    CalcitTypeAnnotation::TypeRef(name, _) => {
      let reference = name.trim_start_matches('\'').trim_start_matches(':');
      if let Some((ns, def)) = reference.rsplit_once('/')
        && !definition_has_pending_impl_compilation(ns, def)
        && let Some(resolved) = resolve_program_value_for_preprocess(ns, def, None)
      {
        return match resolved {
          Calcit::StructDef(definition) => Some(definition.impls.clone()),
          Calcit::EnumDef(definition) => Some(definition.impls().to_vec()),
          _ => ty
            .resolve_to_struct()
            .map(|definition| definition.impls)
            .or_else(|| ty.resolve_to_enum().map(|definition| definition.impls().to_vec())),
        };
      }
      ty.resolve_to_struct()
        .map(|definition| definition.impls)
        .or_else(|| ty.resolve_to_enum().map(|definition| definition.impls().to_vec()))
    }
    _ => None,
  }
}

pub(super) fn with_replaced_impls(ty: &Arc<CalcitTypeAnnotation>, impls: Vec<Arc<CalcitImpl>>) -> Arc<CalcitTypeAnnotation> {
  match ty.as_ref() {
    CalcitTypeAnnotation::StructDef(definition) => {
      let mut updated = definition.as_ref().clone();
      updated.impls = impls;
      Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(updated)))
    }
    CalcitTypeAnnotation::Struct(definition, args) => {
      let mut updated = definition.as_ref().clone();
      updated.impls = impls;
      Arc::new(CalcitTypeAnnotation::Struct(Arc::new(updated), args.clone()))
    }
    CalcitTypeAnnotation::EnumDef(definition) => {
      let mut updated = definition.as_ref().clone();
      updated.set_impls(impls);
      Arc::new(CalcitTypeAnnotation::EnumDef(Arc::new(updated)))
    }
    CalcitTypeAnnotation::Enum(definition, args) => {
      let mut updated = definition.as_ref().clone();
      updated.set_impls(impls);
      Arc::new(CalcitTypeAnnotation::Enum(Arc::new(updated), args.clone()))
    }
    CalcitTypeAnnotation::TypeRef(_, args) => {
      if let Some(mut updated) = ty.resolve_to_struct() {
        updated.impls = impls;
        Arc::new(CalcitTypeAnnotation::Struct(Arc::new(updated), args.clone()))
      } else if let Some(mut updated) = ty.resolve_to_enum() {
        updated.set_impls(impls);
        Arc::new(CalcitTypeAnnotation::Enum(Arc::new(updated), args.clone()))
      } else {
        ty.clone()
      }
    }
    _ => ty.clone(),
  }
}

pub(super) fn compatible_if_join(
  true_type: &Arc<CalcitTypeAnnotation>,
  false_type: &Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let true_accepts_false = true_type.as_ref().is_compatible_with(false_type.as_ref());
  let false_accepts_true = false_type.as_ref().is_compatible_with(true_type.as_ref());
  // A generic parameter joined with a different type has no single branch
  // type: picking the concrete side would fold later predicates such as
  // `enum?` (#1779), and picking the parameter would accept a concrete value
  // where the parameter is required. Leave the join unresolved.
  if (matches!(true_type.as_ref(), CalcitTypeAnnotation::TypeVar(_)) || matches!(false_type.as_ref(), CalcitTypeAnnotation::TypeVar(_)))
    && true_type != false_type
  {
    return None;
  }
  let true_weight = super::super::annotation_dynamic_weight(true_type.as_ref());
  let false_weight = super::super::annotation_dynamic_weight(false_type.as_ref());

  // A candidate branch is a valid join only when the *other* branch is
  // acceptable where it is required. The option wrappers are asymmetric on
  // purpose (`Number` is accepted where `Option<Number>` is required, but not
  // the reverse), so checking the wrong direction would silently drop the
  // option branch and erase the possibility of absence. When both branches are
  // valid, prefer the more Dynamic one so evidence is never narrowed.
  let selected = if false_accepts_true && true_weight >= false_weight {
    true_type.clone()
  } else if true_accepts_false && false_weight >= true_weight {
    false_type.clone()
  } else {
    return None;
  };
  if let (Some(true_impls), Some(false_impls)) = (annotation_impls(true_type.as_ref()), annotation_impls(false_type.as_ref()))
    && !impl_tables_match(&true_impls, &false_impls)
  {
    return Some(with_replaced_impls(&selected, intersect_impls(&true_impls, &false_impls)));
  }
  Some(selected)
}

pub(super) type NominalParts<D> = (Arc<D>, Arc<Vec<Arc<CalcitTypeAnnotation>>>);

pub(super) fn nominal_enum_parts(annotation: &CalcitTypeAnnotation) -> Option<NominalParts<CalcitEnumDef>> {
  match annotation {
    CalcitTypeAnnotation::Enum(definition, arguments) if definition.generics().len() == arguments.len() => {
      Some((definition.clone(), arguments.clone()))
    }
    CalcitTypeAnnotation::TypeRef(_, arguments) => {
      let definition = Arc::new(annotation.resolve_to_enum()?);
      (definition.generics().len() == arguments.len()).then(|| (definition, arguments.clone()))
    }
    _ => None,
  }
}

pub(super) fn nominal_struct_parts(annotation: &CalcitTypeAnnotation) -> Option<NominalParts<crate::calcit::CalcitStructDef>> {
  match annotation {
    CalcitTypeAnnotation::Struct(definition, arguments) if definition.generics.len() == arguments.len() => {
      Some((definition.clone(), arguments.clone()))
    }
    CalcitTypeAnnotation::TypeRef(_, arguments) => {
      let definition = Arc::new(annotation.resolve_to_struct()?);
      (definition.generics.len() == arguments.len()).then(|| (definition, arguments.clone()))
    }
    _ => None,
  }
}

pub(super) fn merge_if_branch_types(
  true_type: Arc<CalcitTypeAnnotation>,
  false_type: Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  // A recursive-input slot still being solved is absent evidence like Never;
  // the solver binds it from the peers it is joined with.
  if matches!(true_type.as_ref(), CalcitTypeAnnotation::Never) || super::super::recursive_inputs::is_pending_slot(&true_type) {
    return Some(false_type);
  }
  if matches!(false_type.as_ref(), CalcitTypeAnnotation::Never) || super::super::recursive_inputs::is_pending_slot(&false_type) {
    return Some(true_type);
  }
  // Root Dynamic admits every value shape. A container with several open
  // slots cannot outrank it merely by accumulating a larger heuristic score.
  if matches!(true_type.as_ref(), CalcitTypeAnnotation::Dynamic) || matches!(false_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
    return Some(calcit::DYNAMIC_TYPE.clone());
  }
  // A shared immutable container shape survives a heterogeneous branch join;
  // only the incompatible member slot becomes open, never a concrete peer.
  let join_member = |left: &Arc<CalcitTypeAnnotation>, right: &Arc<CalcitTypeAnnotation>| {
    merge_if_branch_types(left.clone(), right.clone()).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone())
  };
  match (true_type.as_ref(), false_type.as_ref()) {
    (CalcitTypeAnnotation::List(left), CalcitTypeAnnotation::List(right)) => {
      return Some(Arc::new(CalcitTypeAnnotation::List(join_member(left, right))));
    }
    (CalcitTypeAnnotation::Set(left), CalcitTypeAnnotation::Set(right)) => {
      return Some(Arc::new(CalcitTypeAnnotation::Set(join_member(left, right))));
    }
    (CalcitTypeAnnotation::Map(left_key, left_value), CalcitTypeAnnotation::Map(right_key, right_value)) => {
      return Some(Arc::new(CalcitTypeAnnotation::Map(
        join_member(left_key, right_key),
        join_member(left_value, right_value),
      )));
    }
    _ => {}
  }
  // Parameterized nominal enums and structs join slot-wise via `merge_if_branch_types`
  // so unpopulated `Never` slots refine uniformly from sibling branches (#2942).
  if let (Some((left_def, left_args)), Some((right_def, right_args))) =
    (nominal_enum_parts(true_type.as_ref()), nominal_enum_parts(false_type.as_ref()))
    && !left_args.is_empty()
    && (left_def == right_def || left_def.same_nominal_definition(&right_def))
  {
    let joined_args = left_args
      .iter()
      .zip(right_args.iter())
      .map(|(left, right)| merge_if_branch_types(left.clone(), right.clone()))
      .collect::<Option<Vec<_>>>()?;
    let joined_args = Arc::new(joined_args);
    return Some(Arc::new(if let Some(reference) = left_def.definition_ref() {
      CalcitTypeAnnotation::TypeRef(reference.clone(), joined_args)
    } else {
      CalcitTypeAnnotation::Enum(left_def, joined_args)
    }));
  }
  if let (Some((left_def, left_args)), Some((right_def, right_args))) =
    (nominal_struct_parts(true_type.as_ref()), nominal_struct_parts(false_type.as_ref()))
    && !left_args.is_empty()
    && (left_def == right_def || left_def.same_nominal_definition(&right_def))
  {
    let joined_args = left_args
      .iter()
      .zip(right_args.iter())
      .map(|(left, right)| merge_if_branch_types(left.clone(), right.clone()))
      .collect::<Option<Vec<_>>>()?;
    let joined_args = Arc::new(joined_args);
    return Some(Arc::new(if let Some(reference) = left_def.definition_ref.as_ref() {
      CalcitTypeAnnotation::TypeRef(reference.clone(), joined_args)
    } else {
      CalcitTypeAnnotation::Struct(left_def, joined_args)
    }));
  }
  if let (CalcitTypeAnnotation::TypeRef(left_name, left_args), CalcitTypeAnnotation::TypeRef(right_name, right_args)) =
    (true_type.as_ref(), false_type.as_ref())
    && !left_args.is_empty()
    && left_args.len() == right_args.len()
    && left_name == right_name
    && true_type.resolve_schema_alias().is_none()
    && false_type.resolve_schema_alias().is_none()
  {
    let joined_args = left_args
      .iter()
      .zip(right_args.iter())
      .map(|(left, right)| merge_if_branch_types(left.clone(), right.clone()))
      .collect::<Option<Vec<_>>>()?;
    return Some(Arc::new(CalcitTypeAnnotation::TypeRef(left_name.clone(), Arc::new(joined_args))));
  }
  if let Some(joined) = compatible_if_join(&true_type, &false_type) {
    return Some(joined);
  }

  // A live value joined with nil keeps its evidence and the possibility of
  // absence. Existing nullable types were handled by compatibility above;
  // this is not a nominal Option constructor or evidence for an open value.
  if matches!(true_type.as_ref(), CalcitTypeAnnotation::Nil) {
    return Some(Arc::new(CalcitTypeAnnotation::Nullable(false_type, NullableOrigin::Inferred)));
  }
  if matches!(false_type.as_ref(), CalcitTypeAnnotation::Nil) {
    return Some(Arc::new(CalcitTypeAnnotation::Nullable(true_type, NullableOrigin::Inferred)));
  }

  None
}

/// Check payload evidence without treating unused constructor slots as open values.
pub(crate) fn constructor_payload_is_proven(actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation) -> bool {
  if actual.is_proven_for(expected) {
    return true;
  }
  // Legacy nullable fields store either nil or the inner value directly.
  // Check their payload rather than treating this runtime shape as narrowing.
  if let CalcitTypeAnnotation::Nullable(expected_inner, _) = expected {
    return match actual {
      CalcitTypeAnnotation::Nil => true,
      CalcitTypeAnnotation::Nullable(actual_inner, _) => constructor_payload_is_proven(actual_inner, expected_inner),
      _ => constructor_payload_is_proven(actual, expected_inner),
    };
  }
  false
}

pub(super) fn enum_constructor_type_participation(
  expr: &Calcit,
  definition: &CalcitEnumDef,
  scope: &ScopeTypes,
) -> Option<Vec<Arc<str>>> {
  let Calcit::List(items) = expr else { return None };
  // A compiled constructor wrapper also fixes the variant. Inspect its
  // single tail constructor, never a schema-only promise or an arbitrary name.
  let owned;
  let items = if let Some(Calcit::Import(import)) = items.first() {
    owned = program::lookup_compiled_def(&import.ns, &import.def)?.preprocessed_code;
    let Calcit::List(body) = &owned else { return None };
    if !matches!(body.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) {
      return None;
    }
    let Calcit::List(tail) = body
      .iter()
      .skip(3)
      .filter(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
      .last()?
    else {
      return None;
    };
    tail
  } else {
    items
  };
  if !matches!(
    items.first(),
    Some(Calcit::Proc(CalcitProc::NativeEnumNew | CalcitProc::NativeNamedEnumNew))
  ) {
    return None;
  }
  let Calcit::Tag(tag) = items.get(2)? else { return None };
  let prototype = resolve_enum_value(items.get(1)?, scope)?;
  if &prototype != definition && !prototype.same_nominal_definition(definition) {
    return None;
  }
  let variant = definition.find_variant_by_name(tag.ref_str())?;
  (items.len() == variant.arity() + 3).then(|| crate::calcit::type_annotation::free_type_variable_names(variant.payload_types()))
}

/// Reuse branch joining where several callbacks share one returned value contract.
pub(crate) fn join_return_types(
  left: Arc<CalcitTypeAnnotation>,
  right: Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  merge_if_branch_types(left, right)
}

/// Whether immutable members retain absence evidence that inference may refine.
/// Mutable Ref payloads and callable contracts must keep their declared types.
pub(in super::super) fn has_inferred_empty_slot(annotation: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  let empty = |value: &Arc<T>| matches!(value.as_ref(), T::Never) || has_inferred_empty_slot(value);
  match annotation {
    T::List(member) | T::Set(member) => empty(member),
    T::Map(key, value) => empty(key) || empty(value),
    T::Enum(_, args) | T::TypeRef(_, args) if annotation.resolve_to_enum().is_some() => args.iter().any(empty),
    _ => false,
  }
}

/// Collect lexical tail-transfer evidence without completing unresolved inputs.
/// Nested functions and quoted data do not belong to the current transfer scope.
pub(in super::super) fn lexical_recur_inputs(
  body: &[Calcit],
  scope_types: &ScopeTypes,
  arity: usize,
) -> Vec<Vec<Option<Arc<CalcitTypeAnnotation>>>> {
  let mut transfers = Vec::new();
  let Some(tail) = body.iter().rev().find(|form| !builtins::syntax::is_function_metadata_hint(form)) else {
    return transfers;
  };
  let mut pending = vec![(tail, scope_types.clone())];
  while let Some((expr, scope)) = pending.pop() {
    let arguments = match expr {
      Calcit::Recur(arguments) => arguments.iter().collect::<Vec<_>>(),
      Calcit::List(items) => {
        let Some(head) = items.first() else {
          continue;
        };
        match head {
          Calcit::Proc(CalcitProc::Recur) => items.iter().skip(1).collect(),
          Calcit::Syntax(CalcitSyntax::CoreLet, _) => {
            if let Some(tail) = items.iter().last() {
              pending.push((tail, core_let_scope(items, &scope)));
            }
            continue;
          }
          Calcit::Syntax(CalcitSyntax::If, _) => {
            pending.extend(items.iter().skip(2).map(|branch| (branch, scope.clone())));
            continue;
          }
          Calcit::Syntax(CalcitSyntax::Match, _) => {
            let Some(branches) = preprocessed_match_branches(items) else {
              continue;
            };
            for (pattern, branch) in branches {
              let mut branch_scope = scope.clone();
              bind_pattern_scope(pattern, &mut branch_scope);
              pending.push((branch, branch_scope));
            }
            continue;
          }
          // A function-valued expression or a quote is not a lexical transfer.
          _ => continue,
        }
      }
      _ => continue,
    };
    if arguments.len() != arity {
      continue;
    }
    transfers.push(arguments.into_iter().map(|argument| resolve_type_value(argument, &scope)).collect());
  }
  transfers
}

pub(super) fn infer_if_branches(
  xs: &CalcitList,
  scope_types: &ScopeTypes,
  track_completeness: bool,
) -> (Option<Arc<CalcitTypeAnnotation>>, bool) {
  if xs.len() < 3 {
    return (None, false);
  }

  let Some(true_expr) = xs.get(2) else {
    return (None, false);
  };
  let resolve_branch = |branch: &Calcit| -> (Option<Arc<CalcitTypeAnnotation>>, bool) {
    if track_completeness {
      resolve_type_and_impl_completeness(branch, scope_types)
    } else {
      (resolve_type_value(branch, scope_types), false)
    }
  };
  if let Some(false_expr) = xs.get(3) {
    let complete_arity = xs.len() == 4;
    // A direct raise has no value to join with the live branch. Keep an
    // ordinary Dynamic branch in the join; only proven divergence is bottom.
    if expression_definitely_diverges(true_expr) {
      if expression_definitely_diverges(false_expr) {
        return (resolve_type_value(false_expr, scope_types), false);
      }
      let (ty, branch_complete) = resolve_branch(false_expr);
      let complete = complete_arity
        && ty
          .as_deref()
          .is_some_and(|resolved| branch_complete && !matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)));
      return (ty, complete);
    }
    if expression_definitely_diverges(false_expr) {
      let (ty, branch_complete) = resolve_branch(true_expr);
      let complete = complete_arity
        && ty
          .as_deref()
          .is_some_and(|resolved| branch_complete && !matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)));
      return (ty, complete);
    }
    let (Some(true_type), true_complete) = resolve_branch(true_expr) else {
      return (None, false);
    };
    let (Some(false_type), false_complete) = resolve_branch(false_expr) else {
      return (None, false);
    };
    let common_branch_impls = match (annotation_impls(true_type.as_ref()), annotation_impls(false_type.as_ref())) {
      (Some(left), Some(right)) => {
        let agrees = impl_tables_match(&left, &right);
        Some((agrees, (!agrees).then(|| intersect_impls(&left, &right))))
      }
      _ => None,
    };
    let branch_impls_agree = common_branch_impls.as_ref().is_none_or(|(agrees, _)| *agrees);
    let joined = merge_if_branch_types(true_type, false_type).map(|resolved| {
      if let Some((_, Some(common))) = &common_branch_impls {
        with_replaced_impls(&resolved, common.clone())
      } else {
        resolved
      }
    });
    // A joined `TypeRef` or mismatched branch impl table may omit or overstate
    // runtime impls attached on only one branch.
    let complete = complete_arity
      && branch_impls_agree
      && true_complete
      && false_complete
      && joined
        .as_deref()
        .is_some_and(|resolved| !matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)));
    (joined, complete)
  } else {
    let unit_type = Arc::new(CalcitTypeAnnotation::Unit);
    if expression_definitely_diverges(true_expr) {
      return (Some(unit_type), false);
    }
    let Some(true_type) = resolve_branch(true_expr).0 else {
      return (None, false);
    };
    (merge_if_branch_types(true_type, unit_type), false)
  }
}

pub(crate) fn infer_if_return_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  infer_if_branches(xs, scope_types, false).0
}

/// Join normal and caught values without evaluating the lazy handler. Its
/// invocation consumes the runtime's String error, not the enclosing return
/// declaration. Unknown or incompatible handler inputs retain missing proof.
pub(super) fn infer_try_return_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() != 3 {
    return None;
  }
  let body = xs.get(1)?;
  let handler = xs.get(2)?;
  if expression_definitely_diverges(handler) {
    return if expression_definitely_diverges(body) {
      Some(crate::calcit::type_annotation::NEVER_TYPE.clone())
    } else {
      resolve_type_value(body, scope_types)
    };
  }
  let signature = resolve_type_value(handler, scope_types)?.resolve_to_nonoptional_fn()?;
  // Match ordinary calls: only fixed functions fill omitted trailing Options.
  // Variadic functions still require every fixed argument before their rest.
  let trailing_options = if signature.rest_type.is_some() {
    0
  } else {
    calcit::trailing_option_arg_count(&signature.arg_types, signature.arg_types.len())
  };
  if signature.fn_kind != SchemaKind::Fn
    || signature.arg_types.len() - trailing_options > 1
    || signature.arg_types.is_empty() && signature.rest_type.is_none()
  {
    return None;
  }
  let argument = Calcit::Str(Arc::from(""));
  let expected = signature.arg_types.first().or(signature.rest_type.as_ref())?;
  let mut bindings = HashMap::new();
  if !CalcitTypeAnnotation::String
    .prove_with_bindings(expected, &mut bindings)
    .is_proven()
  {
    return None;
  }
  let call = Calcit::from(vec![handler.clone(), argument]);
  let caught = resolve_type_value(&call, scope_types)?;
  if expression_definitely_diverges(body) {
    return Some(caught);
  }
  let normal = resolve_type_value(body, scope_types)?;
  merge_if_branch_types(normal, caught)
}

/// Infer independent function exits without assigning a value type to tail recur.
/// A transfer is valid only against the current lexical parameter contract.
/// Ordinary expression inference intentionally continues to treat recur as unknown.
/// Host handles are external-object traits, opaque JS objects and callables;
/// their shape may be unverifiable, unlike Calcit data that a decoder can check.
pub(super) fn unsafe_coerce_targets_host_handle(form: Option<&Calcit>) -> bool {
  let Some(form) = form else { return false };
  let target = resolve_program_trait_refs_for_body(CalcitTypeAnnotation::parse_type_annotation_form_with_generics(form, &[]));
  // An ordinary Calcit trait describes Calcit values with impls, so a host
  // value coerced to it still needs proof; only external-object traits qualify.
  let host_object = |annotation: &CalcitTypeAnnotation| match annotation {
    CalcitTypeAnnotation::JsObject => true,
    CalcitTypeAnnotation::Trait(trait_def) => trait_is_external_object(trait_def),
    CalcitTypeAnnotation::TraitSet(traits) => !traits.is_empty() && traits.iter().all(|trait_def| trait_is_external_object(trait_def)),
    _ => false,
  };
  match target.as_ref() {
    // A callable's parameter and result types cannot be checked at runtime either.
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => true,
    CalcitTypeAnnotation::Nullable(inner, NullableOrigin::JsHost) => host_object(inner),
    other => host_object(other),
  }
}

pub(crate) fn infer_function_exit_type(
  expr: &Calcit,
  scope_types: &ScopeTypes,
  parameters: &[Arc<CalcitTypeAnnotation>],
) -> Option<Arc<CalcitTypeAnnotation>> {
  enum Exit {
    Value(Arc<CalcitTypeAnnotation>),
    Transfer,
  }

  fn infer(expr: &Calcit, scope: &ScopeTypes, parameters: &[Arc<CalcitTypeAnnotation>]) -> Option<Exit> {
    let Calcit::List(items) = expr else {
      return resolve_type_value(expr, scope).map(Exit::Value);
    };
    match items.first()? {
      Calcit::Proc(CalcitProc::Recur) => recur_preserves_parameters(items, scope, parameters).then_some(Exit::Transfer),
      Calcit::Syntax(CalcitSyntax::CoreLet, _) => {
        let tail = items.get(items.len().checked_sub(1)?)?;
        infer(tail, &core_let_scope(items, scope), parameters)
      }
      Calcit::Syntax(CalcitSyntax::If, _) if items.len() == 4 => {
        let left = items.get(2)?;
        let right = items.get(3)?;
        let left_exit = if expression_definitely_diverges(left) {
          Exit::Transfer
        } else {
          infer(left, scope, parameters)?
        };
        let right_exit = if expression_definitely_diverges(right) {
          Exit::Transfer
        } else {
          infer(right, scope, parameters)?
        };
        match (left_exit, right_exit) {
          (Exit::Transfer, other) | (other, Exit::Transfer) => Some(other),
          (Exit::Value(left_type), Exit::Value(right_type)) => merge_if_branch_types(left_type, right_type).map(Exit::Value),
        }
      }
      Calcit::Syntax(CalcitSyntax::Match, _) => {
        // Each branch exits with its own value or transfers through recur.
        // Value branches must share one proven type; recur branches add none.
        let mut value: Option<Arc<CalcitTypeAnnotation>> = None;
        for (pattern, body) in preprocessed_match_branches(items)? {
          if expression_definitely_diverges(body) {
            continue;
          }
          let mut branch_scope = scope.clone();
          bind_pattern_scope(pattern, &mut branch_scope);
          if let Exit::Value(branch_type) = infer(body, &branch_scope, parameters)? {
            value = Some(match value {
              None => branch_type,
              Some(current) => merge_if_branch_types(current, branch_type)?,
            });
          }
        }
        Some(value.map_or(Exit::Transfer, Exit::Value))
      }
      _ => resolve_type_value(expr, scope).map(Exit::Value),
    }
  }

  match infer(expr, scope_types, parameters)? {
    Exit::Value(value) => Some(value),
    // A recursive cycle alone cannot independently establish a return contract.
    Exit::Transfer => None,
  }
}

/// Whether a `recur` form passes arguments that prove the loop parameters.
pub(super) fn recur_preserves_parameters(items: &CalcitList, scope: &ScopeTypes, parameters: &[Arc<CalcitTypeAnnotation>]) -> bool {
  if items.len() != parameters.len() + 1 {
    return false;
  }
  let mut bindings = HashMap::new();
  for (argument, expected) in items.iter().skip(1).zip(parameters) {
    let Some(actual) = resolve_type_value(argument, scope) else {
      return false;
    };
    // Recur preserves the current instantiation. Unlike a new call,
    // it cannot infer fresh substitutions for lexical type variables;
    // passing a parameter's own type variable through is the identity.
    if !matches!(
      actual.prove_with_bindings(expected, &mut bindings),
      crate::calcit::type_annotation::TypeProof::Proven
    ) || !bindings
      .iter()
      .all(|(name, bound)| matches!(bound.as_ref(), CalcitTypeAnnotation::TypeVar(same) if same == name))
    {
      return false;
    }
  }
  true
}

/// Prove each value exit of a function body whose tail may `recur`, under the
/// branch scope preprocessing applied. Returns the number of value exits, or
/// `None` when a recur exit does not preserve the parameters or a value exit
/// fails `prove`. Recur transfers add no value exit, so a caller must still
/// require at least one (#2073).
pub(crate) fn prove_function_value_exits(
  expr: &Calcit,
  scope: &ScopeTypes,
  parameters: &[Arc<CalcitTypeAnnotation>],
  prove: &mut dyn FnMut(&Calcit, &ScopeTypes) -> bool,
) -> Option<usize> {
  if expression_definitely_diverges(expr) {
    return Some(0);
  }
  let Calcit::List(items) = expr else {
    return prove(expr, scope).then_some(1);
  };
  match items.first() {
    Some(Calcit::Proc(CalcitProc::Recur)) => recur_preserves_parameters(items, scope, parameters).then_some(0),
    Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
      let tail = items.get(items.len().checked_sub(1)?)?;
      prove_function_value_exits(tail, &core_let_scope(items, scope), parameters, prove)
    }
    Some(Calcit::Syntax(CalcitSyntax::If, _)) if matches!(items.len(), 3 | 4) => {
      let narrowing = super::super::extract_predicate_bindings(items.get(1)?, scope);
      let mut true_scope = scope.clone();
      if let Some((symbol, narrowed)) = narrowing.true_binding {
        true_scope.insert(symbol, narrowed);
      }
      let mut false_scope = scope.clone();
      if let Some((symbol, narrowed)) = narrowing.false_binding {
        false_scope.insert(symbol, narrowed);
      }
      let left = prove_function_value_exits(items.get(2)?, &true_scope, parameters, prove)?;
      let right = prove_function_value_exits(items.get(3).unwrap_or(&Calcit::Unit), &false_scope, parameters, prove)?;
      Some(left + right)
    }
    Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
      let mut count = 0;
      for (pattern, body) in preprocessed_match_branches(items)? {
        let mut branch_scope = scope.clone();
        bind_pattern_scope(pattern, &mut branch_scope);
        count += prove_function_value_exits(body, &branch_scope, parameters, prove)?;
      }
      Some(count)
    }
    _ => prove(expr, scope).then_some(1),
  }
}

/// Read pattern/body pairs from pair-based or indexed preprocessed matches.
/// Absent indexed branches are skipped; malformed branch pairs reject inference.
pub(in super::super) fn preprocessed_match_branches(xs: &CalcitList) -> Option<Vec<(&Calcit, &Calcit)>> {
  if xs.len() < 3 {
    return None;
  }

  let indexed_table = matches!(xs.get(2), Some(Calcit::EnumDef(_)));
  let branches = if indexed_table {
    let Calcit::List(table) = xs.get(3)? else { return None };
    table.iter().collect::<Vec<_>>()
  } else {
    xs.iter().skip(2).collect::<Vec<_>>()
  };
  let mut bodies = Vec::with_capacity(branches.len());
  for branch in branches {
    if indexed_table && matches!(branch, Calcit::Nil) {
      continue;
    }
    let Calcit::List(pair) = branch else { return None };
    if pair.len() != 2 {
      return None;
    }
    bodies.push((pair.first()?, pair.get(1)?));
  }
  Some(bodies)
}

/// Project validated match branches when only their bodies are needed.
pub(super) fn preprocessed_match_bodies(xs: &CalcitList) -> Option<Vec<&Calcit>> {
  Some(preprocessed_match_branches(xs)?.into_iter().map(|(_, body)| body).collect())
}

/// A Dynamic binder must shadow same-named outer evidence, too.
pub(in super::super) fn bind_pattern_scope(pattern: &Calcit, scope: &mut ScopeTypes) {
  match pattern {
    Calcit::Local(local) => {
      scope.insert(local.sym.clone(), local.type_info.clone());
      if !is_statically_coherent_nominal_type(&local.type_info) {
        scope.mark_incomplete_impls(local.sym.clone());
      }
    }
    Calcit::Symbol { sym, .. } if sym.as_ref() != "_" => {
      scope.insert(sym.clone(), calcit::DYNAMIC_TYPE.clone());
      scope.mark_incomplete_impls(sym.clone());
    }
    Calcit::List(items) => {
      for item in items.iter() {
        bind_pattern_scope(item, scope);
      }
    }
    _ => {}
  }
}

/// Infer a core-let initializer in its parent scope, then bind its local name.
/// Missing evidence becomes Dynamic and still shadows same-named outer evidence.
/// Resolves type evidence and impl completeness in a single pass so nested
/// `CoreLet` initializers are visited once.
pub(in super::super) fn core_let_scope(items: &CalcitList, scope_types: &ScopeTypes) -> ScopeTypes {
  let mut scope = scope_types.clone();
  if let Some(Calcit::List(pair)) = items.get(1)
    && let (Some(binder), Some(value)) = (pair.first(), pair.get(1))
    && let Some(sym) = match binder {
      Calcit::Local(local) => Some(&local.sym),
      Calcit::Symbol { sym, .. } if sym.as_ref() != "_" => Some(sym),
      _ => None,
    }
  {
    let (evidence, complete) = resolve_type_and_impl_completeness(value, scope_types);
    let evidence = evidence.unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
    scope.insert(sym.clone(), evidence);
    if !complete {
      scope.mark_incomplete_impls(sym.clone());
    }
  }
  scope
}

/// Project each reachable match branch's result in its lexical payload scope.
pub(in super::super) fn match_branch_types(xs: &CalcitList, scope_types: &ScopeTypes) -> Vec<Option<Arc<CalcitTypeAnnotation>>> {
  let mut branches = Vec::new();
  let Some(pairs) = preprocessed_match_branches(xs) else {
    return branches;
  };
  let scrutinee_enum = xs.get(1).and_then(|scrutinee| {
    let ty = resolve_type_value(scrutinee, scope_types)?;
    let def = ty.resolve_to_enum()?;
    Some((ty, def))
  });
  for (pattern, branch_expr) in pairs {
    if expression_definitely_diverges(branch_expr) {
      continue;
    }
    let mut branch_scope = scope_types.clone();
    bind_pattern_scope(pattern, &mut branch_scope);
    if let (Some((scrutinee_ty, enum_def)), Calcit::List(items)) = (&scrutinee_enum, pattern)
      && let Some(Calcit::Tag(variant_tag)) = items.first()
      && let Some(variant) = enum_def
        .variants()
        .iter()
        .find(|v| v.tag.ref_str().trim_start_matches(':') == variant_tag.ref_str().trim_start_matches(':'))
    {
      let applied_args = match scrutinee_ty.as_ref() {
        CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => args.as_slice(),
        _ => &[],
      };
      let mut subst = HashMap::new();
      if applied_args.len() == enum_def.generics().len() {
        for (gen_name, arg_ty) in enum_def.generics().iter().zip(applied_args.iter()) {
          subst.insert(gen_name.clone(), arg_ty.clone());
        }
      }
      for (idx, binder) in items.iter().skip(1).enumerate() {
        if let Calcit::Symbol { sym, .. } = binder
          && sym.as_ref() != "_"
          && let Some(payload_ty) = variant.payload_types().get(idx)
        {
          let resolved_payload = if subst.is_empty() {
            payload_ty.clone()
          } else {
            payload_ty.substitute_type_vars(&subst)
          };
          branch_scope.insert(sym.clone(), resolved_payload.clone());
          if !is_statically_coherent_nominal_type(&resolved_payload) {
            branch_scope.mark_incomplete_impls(sym.clone());
          }
        }
      }
    }
    branches.push(resolve_type_value(branch_expr, &branch_scope));
  }
  branches
}

/// Merge the body types of a preprocessed `match` expression.
pub(super) fn infer_match_return_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let branches = match_branch_types(xs, scope_types).into_iter().collect::<Option<Vec<_>>>()?;
  let mut inferred: Option<Arc<CalcitTypeAnnotation>> = None;
  for branch_type in branches {
    inferred = Some(match inferred {
      Some(previous) => merge_if_branch_types(previous, branch_type)?,
      None => branch_type,
    });
  }
  inferred
}

pub fn expression_definitely_diverges(expr: &Calcit) -> bool {
  // Inspect only guaranteed exits, not conditional initializers or recur.
  // An iterative walk also handles deeply expanded lexical wrappers.
  let mut pending = vec![expr];
  while let Some(expr) = pending.pop() {
    let Calcit::List(items) = expr else { return false };
    match items.first() {
      Some(Calcit::Proc(CalcitProc::Raise | CalcitProc::Unreachable | CalcitProc::NativeUnreachable)) => {}
      Some(Calcit::Import(CalcitImport { ns, def, .. })) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "raise" => {}
      Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) if items.len() >= 3 => {
        pending.push(items.get(items.len() - 1).expect("validated lexical tail"));
      }
      Some(Calcit::Syntax(CalcitSyntax::If, _)) if items.len() == 4 => {
        pending.extend(items.iter().skip(2));
      }
      Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
        let Some(branches) = preprocessed_match_bodies(items) else {
          return false;
        };
        if branches.is_empty() {
          return false;
        }
        pending.extend(branches);
      }
      _ => return false,
    }
  }
  true
}
