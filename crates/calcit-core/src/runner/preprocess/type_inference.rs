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

use crate::calcit::NullableOrigin;
use std::sync::Arc;
use std::{
  cell::RefCell,
  collections::{HashMap, HashSet},
};

use crate::calcit::type_annotation::{code_declares_data_definition, code_resolves_to_nominal_type_def};
use crate::{
  builtins,
  calcit::{
    self, Calcit, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitImpl, CalcitImport, CalcitList, CalcitProc, CalcitStructDef,
    CalcitStructValue, CalcitSyntax, CalcitTrait, CalcitTypeAnnotation, ImportInfo, SchemaKind, resolve_type_slot,
  },
  call_stack::CallStackList,
  program, runner,
};
use cirru_edn::EdnTag;

use super::{
  ScopeTypes,
  checked_call_contract::{resolve_checked_call_contract, select_fn_case},
  find_method_entry_for_type, find_trait_field_type, get_impls_from_type, lookup_source_backed_trait_def, method_receiver_bindings,
  reachable_dispatch_traits, resolve_local_type_refs_for_body, resolve_namespace_type_refs_for_body,
  resolve_program_trait_refs_for_body, selected_trait_method, tag_annotation, trait_is_external_object, trait_list_from_type,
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
  async_invocation_result(value.as_ref()).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone())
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
      // First check if the local has inline type_info, then fall back to scope_types
      if matches!(*local.type_info, CalcitTypeAnnotation::Dynamic) {
        let scoped = scope_types.get(&local.sym).cloned();
        scoped.map(resolve_trait_type_ref)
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
    return Arc::new(CalcitTypeAnnotation::Trait(Arc::new(trait_def.with_definition_ref(ns, def))));
  }
  if let Some(resolved) = infer_definition_value_type(ns, def)
    && matches!(
      resolved.as_ref(),
      CalcitTypeAnnotation::Trait(_) | CalcitTypeAnnotation::TraitSet(_)
    )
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

// ---------------------------------------------------------------------------
// If-branch type merging
// ---------------------------------------------------------------------------

fn same_impl_entry(left: &Arc<CalcitImpl>, right: &Arc<CalcitImpl>) -> bool {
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

fn intersect_impls(left: &[Arc<CalcitImpl>], right: &[Arc<CalcitImpl>]) -> Vec<Arc<CalcitImpl>> {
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

fn with_replaced_impls(ty: &Arc<CalcitTypeAnnotation>, impls: Vec<Arc<CalcitImpl>>) -> Arc<CalcitTypeAnnotation> {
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

fn compatible_if_join(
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
  let true_weight = super::annotation_dynamic_weight(true_type.as_ref());
  let false_weight = super::annotation_dynamic_weight(false_type.as_ref());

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

type NominalParts<D> = (Arc<D>, Arc<Vec<Arc<CalcitTypeAnnotation>>>);

fn nominal_enum_parts(annotation: &CalcitTypeAnnotation) -> Option<NominalParts<CalcitEnumDef>> {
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

fn nominal_struct_parts(annotation: &CalcitTypeAnnotation) -> Option<NominalParts<crate::calcit::CalcitStructDef>> {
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

fn merge_if_branch_types(
  true_type: Arc<CalcitTypeAnnotation>,
  false_type: Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  // A recursive-input slot still being solved is absent evidence like Never;
  // the solver binds it from the peers it is joined with.
  if matches!(true_type.as_ref(), CalcitTypeAnnotation::Never) || super::recursive_inputs::is_pending_slot(&true_type) {
    return Some(false_type);
  }
  if matches!(false_type.as_ref(), CalcitTypeAnnotation::Never) || super::recursive_inputs::is_pending_slot(&false_type) {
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

fn enum_constructor_type_participation(expr: &Calcit, definition: &CalcitEnumDef, scope: &ScopeTypes) -> Option<Vec<Arc<str>>> {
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
pub(super) fn has_inferred_empty_slot(annotation: &CalcitTypeAnnotation) -> bool {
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
pub(super) fn lexical_recur_inputs(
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

fn infer_if_branches(xs: &CalcitList, scope_types: &ScopeTypes, track_completeness: bool) -> (Option<Arc<CalcitTypeAnnotation>>, bool) {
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
fn infer_try_return_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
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
fn unsafe_coerce_targets_host_handle(form: Option<&Calcit>) -> bool {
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
fn recur_preserves_parameters(items: &CalcitList, scope: &ScopeTypes, parameters: &[Arc<CalcitTypeAnnotation>]) -> bool {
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
      let narrowing = super::extract_predicate_bindings(items.get(1)?, scope);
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
pub(super) fn preprocessed_match_branches(xs: &CalcitList) -> Option<Vec<(&Calcit, &Calcit)>> {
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
fn preprocessed_match_bodies(xs: &CalcitList) -> Option<Vec<&Calcit>> {
  Some(preprocessed_match_branches(xs)?.into_iter().map(|(_, body)| body).collect())
}

/// A Dynamic binder must shadow same-named outer evidence, too.
pub(super) fn bind_pattern_scope(pattern: &Calcit, scope: &mut ScopeTypes) {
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
pub(super) fn core_let_scope(items: &CalcitList, scope_types: &ScopeTypes) -> ScopeTypes {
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
pub(super) fn match_branch_types(xs: &CalcitList, scope_types: &ScopeTypes) -> Vec<Option<Arc<CalcitTypeAnnotation>>> {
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
fn infer_match_return_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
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
fn mask_deferred_callback_return(expected: &CalcitTypeAnnotation, deferred: &HashSet<Arc<str>>) -> Option<CalcitTypeAnnotation> {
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
pub(super) fn prepare_generic_call_inputs<'a>(
  proof: &mut crate::calcit::type_annotation::CallTypeProof,
  generics: &[Arc<str>],
  arg_types: &[Arc<CalcitTypeAnnotation>],
  rest_type: Option<&Arc<CalcitTypeAnnotation>>,
  arguments: impl IntoIterator<Item = (&'a Calcit, &'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation)>,
) {
  let deferred = super::output_only_callback_generics(generics, arg_types, rest_type);
  let mut primary: Vec<(&'a CalcitTypeAnnotation, std::borrow::Cow<'a, CalcitTypeAnnotation>)> = Vec::new();
  let mut deferred_inputs: Vec<(&'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation)> = Vec::new();

  for (argument, actual, expected) in arguments {
    if matches!(expected, CalcitTypeAnnotation::Dynamic) || super::empty_container_has_no_type_evidence(argument, expected) {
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

fn resolve_generic_return_type_parts<'a>(
  generics: &[Arc<str>],
  arg_types: &[Arc<CalcitTypeAnnotation>],
  rest_type: Option<&Arc<CalcitTypeAnnotation>>,
  return_type: &Arc<CalcitTypeAnnotation>,
  call_args: impl Iterator<Item = &'a Calcit>,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  resolve_generic_return_type_parts_with_where_bounds(generics, &[], arg_types, rest_type, return_type, call_args, scope_types)
}

fn resolve_generic_return_type_parts_with_where_bounds<'a>(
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
    if !drives_assoc_projection && super::empty_container_has_no_type_evidence(arg, expected_type) {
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
fn contract_return_captures_only_inputs<'a>(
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
fn case_args_proven_for_return(
  case: &calcit::CalcitFnTypeAnnotation,
  fn_ns: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> bool {
  let arity = case.call_arity();
  if args.len() < arity.min || arity.max.is_some_and(|max| args.len() > max) {
    return false;
  }
  if !super::strict_types_enabled() {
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

pub(crate) fn infer_return_type_from_compiled_callable(
  ns: &str,
  def: &str,
  call_expr: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  // A tuple position always exists, so `nth` with a literal index returns the
  // bare slot value, matching its `&list:nth` lowering. A named tuple alias
  // reads like its inline tuple, as the lowering expands it.
  if ns == calcit::CORE_NS
    && def == "nth"
    && let (Some(receiver), Some(index)) = (call_expr.get(1), call_expr.get(2))
    && let Some(receiver_type) = resolve_type_value(receiver, scope_types)
    && let receiver_type = CalcitTypeAnnotation::expand_schema_alias(&receiver_type)
    && let CalcitTypeAnnotation::Tuple(slots) = receiver_type.as_ref()
    && let Ok(index) = tuple_literal_index(index, slots.len())
  {
    return Some(slots[index].clone());
  }
  if ns == calcit::CORE_NS {
    let args = call_expr.drop_left();
    // Lowered `&list:map` (homogeneous tuple length) and `&map:map` (closed
    // pair-tuple output) retain the checked `"map"` contract so pipelines keep
    // concrete output types.
    if def == "&list:map"
      && let Some(receiver) = args.first()
      && let Some(receiver_type) = resolve_type_value(receiver, scope_types)
      && let receiver_type = CalcitTypeAnnotation::expand_schema_alias(&receiver_type)
      && let CalcitTypeAnnotation::Tuple(slots) = receiver_type.as_ref()
      && CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some()
      && let Some(mapped) = infer_return_type_from_compiled_callable(ns, "map", call_expr, scope_types)
      && matches!(mapped.as_ref(), CalcitTypeAnnotation::Tuple(_))
    {
      return Some(mapped);
    }
    if matches!(def, "&list:map" | "&map:map")
      && let Some(contract) = resolve_checked_call_contract(ns, "map", &args, scope_types)
      && contract_return_captures_only_inputs(&contract.return_type, args.iter(), scope_types)
    {
      let keep = match def {
        "&list:map" => matches!(contract.return_type.as_ref(), CalcitTypeAnnotation::Tuple(_)),
        "&map:map" => {
          matches!(contract.return_type.as_ref(), CalcitTypeAnnotation::Map(_, _))
            && !matches!(
              contract.return_type.as_ref(),
              CalcitTypeAnnotation::Map(k, v)
                if matches!(k.as_ref(), CalcitTypeAnnotation::Dynamic) && matches!(v.as_ref(), CalcitTypeAnnotation::Dynamic)
            )
        }
        _ => false,
      };
      if keep {
        return Some(contract.return_type);
      }
    }
    if let Some(contract) = resolve_checked_call_contract(ns, def, &args, scope_types)
      && contract_return_captures_only_inputs(&contract.return_type, args.iter(), scope_types)
    {
      return Some(contract.return_type);
    }
  }
  if ns == calcit::CORE_NS
    && def == "apply"
    && let Some(inferred) = infer_core_apply_return_type(call_expr, scope_types)
  {
    return Some(inferred);
  }
  if ns == calcit::CORE_NS
    && let Some(inferred) = infer_core_nominal_absence_return_type(def, call_expr, scope_types)
  {
    return Some(inferred);
  }
  if ns == calcit::CORE_NS
    && def == "get-in"
    && let Some(inferred) = infer_core_get_in_return_type(call_expr, scope_types)
  {
    return Some(inferred);
  }
  if ns == calcit::CORE_NS
    && def == "dissoc-in"
    && let Some(inferred) = infer_core_dissoc_in_return_type(call_expr, scope_types)
  {
    return Some(inferred);
  }
  if ns == calcit::CORE_NS
    && def == "update"
    && call_expr.len() == 4
    && let Some(receiver_type) = call_expr.get(1).and_then(|receiver| resolve_type_value(receiver, scope_types))
    && CalcitTypeAnnotation::expand_value_type_aliases(&receiver_type)
      .resolve_to_struct()
      .is_some()
  {
    // Struct update is outside the collection contract but still preserves
    // the nominal receiver for checked field access after the call.
    return Some(receiver_type);
  }
  if ns == calcit::CORE_NS
    && def == "%::"
    && let Some(inferred) = infer_enum_annotation(call_expr, scope_types)
  {
    return Some(inferred);
  }
  if ns == calcit::CORE_NS
    && def == "impl-traits"
    && let Some(inferred) = infer_impl_attachment_type(call_expr, scope_types)
  {
    return Some(inferred);
  }

  // A definition schema is the public contract and is stronger evidence than
  // a Dynamic return inferred from its implementation body. Read it before
  // compiled metadata so generic collection/ref shapes survive call sites.
  // Resolve the declaration before substituting caller argument types. Resolving
  // the result afterward would reinterpret a caller-owned generic payload in ns.
  // Compiler-generated nominal method callables have no Snapshot definition.
  // Their checked trait schema lives in the compiled payload; looking only in
  // source metadata would discard that contract after method lowering.
  let callable_schema = lookup_definition_value_schema(ns, def);
  let declared_schema = resolve_namespace_type_refs_for_body(callable_schema, ns);
  let call_args = call_expr.drop_left();
  let selected_case = match declared_schema.as_ref() {
    CalcitTypeAnnotation::Fn(info) if !info.cases.is_empty() => select_fn_case(info, ns, &call_args, scope_types).filter(|case| {
      let dissoc_map_missing_key = ns == calcit::CORE_NS
        && def == "dissoc"
        && matches!(case.arg_types.first().map(AsRef::as_ref), Some(CalcitTypeAnnotation::Map(_, _)))
        && !call_args
          .iter()
          .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
        && call_args.len() < 2;
      !dissoc_map_missing_key && case_args_proven_for_return(case, ns, &call_args, scope_types)
    }),
    _ => None,
  };
  let open_return = match selected_case.as_deref() {
    Some(case) => matches!(case.return_type.as_ref(), CalcitTypeAnnotation::Dynamic),
    None => {
      matches!(declared_schema.as_ref(), CalcitTypeAnnotation::Fn(info) if matches!(info.return_type.as_ref(), CalcitTypeAnnotation::Dynamic))
    }
  };
  if super::REQUIRE_ASSERTION_PROOF.with(std::cell::Cell::get)
    && selected_case.is_none()
    && (crate::snapshot::schema_annotation_is_missing(&declared_schema) || open_return)
    && let Some(returned) = with_callable_return_inference(ns, def, || {
      // Open metadata is not evidence either way. During an audit, recover
      // the source implementation's actual return without changing its public
      // contract or using a declared return as proof of that implementation.
      let implementation = infer_compiled_definition_implementation_type(ns, def)?;
      let CalcitTypeAnnotation::Fn(implementation) = implementation.as_ref() else {
        return None;
      };
      let signature = match declared_schema.as_ref() {
        CalcitTypeAnnotation::Fn(signature) => signature,
        _ => implementation,
      };
      let returned = resolve_namespace_type_refs_for_body(implementation.return_type.clone(), ns);
      let resolved = resolve_generic_return_type_parts_with_where_bounds(
        signature.generics.as_ref(),
        signature.where_bounds.as_ref(),
        &signature.arg_types,
        signature.rest_type.as_ref(),
        &returned,
        call_expr.iter().skip(1),
        scope_types,
      )
      .or_else(|| (!returned.contains_type_var()).then(|| returned.clone()))?;
      Some(invocation_return_type(signature, resolved, definition_marks_async(ns, def)))
    })
  {
    return Some(returned);
  }
  if let CalcitTypeAnnotation::Fn(info) = declared_schema.as_ref() {
    let active = selected_case.as_deref().unwrap_or(info);
    let declared_return = resolve_generic_return_type_parts_with_where_bounds(
      active.generics.as_ref(),
      active.where_bounds.as_ref(),
      &active.arg_types,
      active.rest_type.as_ref(),
      &active.return_type,
      call_expr.iter().skip(1),
      scope_types,
    )
    // An explicit Dynamic result is a known open contract, not missing
    // inference. Do not let the caller's concrete context fill that gap.
    .or_else(|| (!active.return_type.contains_type_var()).then(|| active.return_type.clone()));
    if let Some(declared_return) = declared_return {
      // A public schema remains authoritative for the nominal shape and type
      // arguments, but an implementation can construct that same nominal
      // type through a top-level `impl-traits` alias. Preserve the attached
      // method table when compiled inference has that stronger evidence.
      if declared_return.resolve_to_struct().is_some()
        && let Some(compiled) = program::lookup_compiled_def(ns, def)
        && let Some(inferred_body_return) = infer_compiled_callable_body_return(ns, def, &compiled.preprocessed_code)
        && let Some(enriched) =
          enrich_declared_struct_return_with_impls(&declared_return, &resolve_namespace_type_refs_for_body(inferred_body_return, ns))
      {
        return Some(invocation_return_type(info, enriched, definition_marks_async(ns, def)));
      }
      return Some(invocation_return_type(info, declared_return, definition_marks_async(ns, def)));
    }
  }
  if let CalcitTypeAnnotation::Macro(signature) = declared_schema.as_ref()
    && let Some(inferred) = infer_macro_call_return_type(ns, def, signature, &call_args, scope_types)
  {
    return Some(inferred);
  }

  // Prefer compiled callable metadata. The four core enum constructors are
  // also needed while the core is bootstrapping, before their payloads are
  // compiled; their declared schemas unlock receiver-first method calls.
  if let Some(compiled) = program::lookup_compiled_def(ns, def) {
    // Avoid evaluating compiled payloads during preprocess type inference.
    // Evaluating function code here can recurse back into preprocess and overflow stack.
    match compiled.preprocessed_code {
      Calcit::List(ref forms) if crate::snapshot::schema_annotation_is_missing(&declared_schema) => {
        // Source-backed definitions retain a preprocessed defn rather than a
        // runtime Fn. Reuse its checked contract, without evaluating the body
        // or replacing an explicit public Dynamic declaration.
        if let Some(CalcitTypeAnnotation::Fn(info)) = forms
          .iter()
          .skip(3)
          .find_map(CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form)
          .as_deref()
        {
          let qualified = resolve_namespace_type_refs_for_body(Arc::new(CalcitTypeAnnotation::Fn(info.clone())), ns);
          let CalcitTypeAnnotation::Fn(info) = qualified.as_ref() else {
            unreachable!("a qualified function annotation remains a function annotation")
          };
          let returned = resolve_generic_return_type_parts_with_where_bounds(
            info.generics.as_ref(),
            info.where_bounds.as_ref(),
            &info.arg_types,
            info.rest_type.as_ref(),
            &info.return_type,
            call_expr.iter().skip(1),
            scope_types,
          )
          .or_else(|| (!info.return_type.contains_type_var()).then(|| info.return_type.clone()))?;
          return Some(invocation_return_type(info, returned, definition_marks_async(ns, def)));
        }
      }
      Calcit::Fn { info, .. } => {
        let qualified = resolve_namespace_type_refs_for_body(Arc::new(CalcitTypeAnnotation::from_calcit_fn(&info)), ns);
        let CalcitTypeAnnotation::Fn(signature) = qualified.as_ref() else {
          unreachable!("a qualified function annotation remains a function annotation")
        };
        if let Some(resolved) = resolve_generic_return_type_parts_with_where_bounds(
          signature.generics.as_ref(),
          signature.where_bounds.as_ref(),
          &signature.arg_types,
          signature.rest_type.as_ref(),
          &signature.return_type,
          call_expr.iter().skip(1),
          scope_types,
        ) {
          return Some(if definition_marks_async(ns, def) {
            pending_async_value(resolved)
          } else {
            resolved
          });
        }
        return Some(if definition_marks_async(ns, def) {
          pending_async_value(signature.return_type.clone())
        } else {
          signature.return_type.clone()
        });
      }
      Calcit::Proc(proc) => {
        if let Some(type_sig) = proc.get_type_signature() {
          return Some(resolve_namespace_type_refs_for_body(type_sig.return_type.clone(), ns));
        }
      }
      _ => {}
    }
  }
  if let Some(Calcit::EnumDef(enum_def)) = resolve_program_value_for_preprocess(ns, def, None) {
    let mut enum_call = Vec::with_capacity(call_expr.len() + 1);
    enum_call.push(Calcit::Proc(CalcitProc::NativeNamedEnumNew));
    enum_call.push(Calcit::EnumDef(enum_def));
    enum_call.extend(call_expr.iter().skip(1).cloned());
    if let Some(inferred) = infer_enum_annotation(&CalcitList::from(enum_call.as_slice()), scope_types) {
      return Some(inferred);
    }
  }

  None
}

thread_local! {
  static INFERRED_CALLABLE_IMPL_RETURNS: RefCell<HashSet<(String, String)>> = RefCell::new(HashSet::new());
}

fn with_callable_return_inference<R>(ns: &str, def: &str, infer: impl FnOnce() -> Option<R>) -> Option<R> {
  let key = (ns.to_owned(), def.to_owned());
  let entered = INFERRED_CALLABLE_IMPL_RETURNS.with(|definitions| definitions.borrow_mut().insert(key.clone()));
  if !entered {
    return None;
  }
  struct Restore((String, String));
  impl Drop for Restore {
    fn drop(&mut self) {
      INFERRED_CALLABLE_IMPL_RETURNS.with(|definitions| {
        definitions.borrow_mut().remove(&self.0);
      });
    }
  }
  let _restore = Restore(key);
  infer()
}

fn infer_compiled_callable_body_return(ns: &str, def: &str, code: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
  with_callable_return_inference(ns, def, || {
    let body = match code {
      Calcit::Fn { info, .. } => info.body.last()?,
      Calcit::List(items)
        if matches!(
          items.first(),
          Some(Calcit::Syntax(
            CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport,
            _
          ))
        ) =>
      {
        items.get(items.len().checked_sub(1)?)?
      }
      _ => return None,
    };
    infer_guaranteed_nominal_impl_return(body)
  })
}

fn infer_guaranteed_nominal_impl_return(expr: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
  if let Calcit::List(items) = expr
    && let Some(head) = items.first()
  {
    match head {
      Calcit::Syntax(CalcitSyntax::CoreLet, _) => {
        return items
          .get(items.len().checked_sub(1)?)
          .and_then(infer_guaranteed_nominal_impl_return);
      }
      Calcit::Syntax(CalcitSyntax::If, _) => {
        let true_type = infer_guaranteed_nominal_impl_return(items.get(2)?);
        let false_expr = items.get(3)?;
        let false_type = infer_guaranteed_nominal_impl_return(false_expr);
        return merge_guaranteed_impl_returns(items.get(2)?, true_type, false_expr, false_type);
      }
      Calcit::Syntax(CalcitSyntax::Match, _) => {
        let mut merged = None;
        for branch_expr in preprocessed_match_bodies(items)? {
          if expression_definitely_diverges(branch_expr) {
            continue;
          }
          let branch_type = infer_guaranteed_nominal_impl_return(branch_expr)?;
          if let Some(previous) = &merged
            && previous != &branch_type
          {
            return None;
          }
          merged = Some(branch_type);
        }
        return merged;
      }
      _ => {}
    }
  }

  infer_type_from_expr(expr, &ScopeTypes::new()).filter(|annotation| match annotation.as_ref() {
    CalcitTypeAnnotation::Struct(struct_def, _) => !struct_def.impls.is_empty(),
    _ => false,
  })
}

fn merge_guaranteed_impl_returns(
  true_expr: &Calcit,
  true_type: Option<Arc<CalcitTypeAnnotation>>,
  false_expr: &Calcit,
  false_type: Option<Arc<CalcitTypeAnnotation>>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  match (true_type, false_type) {
    (Some(a), Some(b)) if a == b => Some(a),
    (Some(a), None) if expression_definitely_diverges(false_expr) => Some(a),
    (None, Some(b)) if expression_definitely_diverges(true_expr) => Some(b),
    _ => None,
  }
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

fn enrich_declared_struct_return_with_impls(
  declared: &Arc<CalcitTypeAnnotation>,
  inferred: &Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let CalcitTypeAnnotation::Struct(inferred_struct, _) = inferred.as_ref() else {
    return None;
  };
  if inferred_struct.impls.is_empty() {
    return None;
  }

  let mut declared_struct = declared.resolve_to_struct()?;
  if declared_struct.name != inferred_struct.name
    || declared_struct.fields != inferred_struct.fields
    || declared_struct.field_types != inferred_struct.field_types
    || declared_struct.generics != inferred_struct.generics
    || declared_struct.where_bounds != inferred_struct.where_bounds
  {
    return None;
  }
  declared_struct.impls.clone_from(&inferred_struct.impls);

  match declared.as_ref() {
    CalcitTypeAnnotation::TypeRef(_, args) | CalcitTypeAnnotation::Struct(_, args) => {
      Some(Arc::new(CalcitTypeAnnotation::Struct(Arc::new(declared_struct), args.clone())))
    }
    _ => None,
  }
}

/// Recover the result of `apply f args` from the concrete callable contract.
///
/// A homogeneous `List<T>` can satisfy the spread only when `T` matches every
/// fixed/rest input in the callable. If that proof is unavailable, keep the
/// public compatibility schema's Dynamic return instead of guessing.
fn infer_core_apply_return_type(call_expr: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let callable_type = call_expr.get(1).and_then(|callable| resolve_type_value(callable, scope_types))?;
  let arguments = call_expr.get(2)?;
  let arguments_type = resolve_type_value(arguments, scope_types)?;
  let signature = callable_type.resolve_to_nonoptional_fn()?;
  let CalcitTypeAnnotation::List(item_type) = arguments_type.as_ref() else {
    return None;
  };
  if !signature.where_bounds.is_empty() || matches!(item_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
    return None;
  }

  let known_length = match arguments {
    Calcit::List(items) if items.first().is_some_and(is_list_constructor) => Some(items.len().saturating_sub(1)),
    _ => None,
  };
  match (&signature.rest_type, known_length) {
    (None, Some(length)) if length == signature.arg_types.len() => {}
    (None, _) => return None,
    (Some(_), Some(length)) if length >= signature.arg_types.len() => {}
    (Some(_), None) if signature.arg_types.is_empty() => {}
    (Some(_), _) => return None,
  }

  let mut bindings = HashMap::new();
  for expected in signature.arg_types.iter().chain(signature.rest_type.iter()) {
    let mut candidate = bindings.clone();
    if !item_type
      .as_ref()
      .prove_with_bindings(expected.as_ref(), &mut candidate)
      .is_proven()
    {
      return None;
    }
    bindings = candidate;
  }
  for generic in signature.generics.iter() {
    bindings.entry(generic.clone()).or_insert_with(|| calcit::DYNAMIC_TYPE.clone());
  }
  let resolved = signature
    .return_type
    .substitute_type_vars_with_where_bounds(&bindings, &signature.where_bounds);
  (!resolved.contains_type_var()).then(|| invocation_return_type(signature.as_ref(), resolved, false))
}

fn core_type_ref(name: &str, args: Vec<Arc<CalcitTypeAnnotation>>) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from(format!("{}/{name}", calcit::CORE_NS)),
    Arc::new(args),
  ))
}

fn infer_core_nominal_absence_return_type(
  def: &str,
  call_expr: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  match def {
    "find" => {
      let element_type = call_expr
        .get(1)
        .and_then(|value| resolve_type_value(value, scope_types))
        .and_then(|value_type| match value_type.as_ref() {
          CalcitTypeAnnotation::List(inner) => Some(inner.clone()),
          _ => None,
        })
        .unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
      Some(core_type_ref("Option", vec![element_type]))
    }
    "find-index" | "index-of" => Some(core_type_ref("Option", vec![tag_annotation("number")])),
    "parse-float" => Some(core_type_ref("Result", vec![tag_annotation("number"), tag_annotation("string")])),
    "get-env" => Some(core_type_ref("Option", vec![tag_annotation("string")])),
    "nil->option" => nil_bridge_result_type(&resolve_type_value(call_expr.get(1)?, scope_types)?),
    // A lowered `map` passing the bridge by name would otherwise instantiate
    // its public schema with the nil join itself as `T`.
    "&list:map" | "&set:map" if super::is_nil_bridge_head(call_expr.get(2)?) => {
      match resolve_type_value(call_expr.get(1)?, scope_types)?.as_ref() {
        CalcitTypeAnnotation::List(item) if def == "&list:map" => {
          Some(Arc::new(CalcitTypeAnnotation::List(nil_bridge_result_type(item)?)))
        }
        CalcitTypeAnnotation::Set(item) if def == "&set:map" => {
          Some(Arc::new(CalcitTypeAnnotation::Set(nil_bridge_result_type(item)?)))
        }
        _ => None,
      }
    }
    _ => None,
  }
}

/// The bridge removes every layer of absence from an inferred nil join (nested
/// missing-else branches stack one layer each), so the payload is the live
/// branch rather than the nullable join itself. A bare nil is always
/// `Option :none`, whose payload slot is uninhabited. Other arguments keep the
/// public `T -> Option<T>` schema.
pub(super) fn nil_bridge_result_type(argument: &Arc<CalcitTypeAnnotation>) -> Option<Arc<CalcitTypeAnnotation>> {
  if matches!(argument.as_ref(), CalcitTypeAnnotation::Nil) {
    return Some(core_type_ref("Option", vec![Arc::new(CalcitTypeAnnotation::Never)]));
  }
  let mut payload = argument;
  while let CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) = payload.as_ref() {
    payload = inner;
  }
  (!Arc::ptr_eq(payload, argument)).then(|| core_type_ref("Option", vec![payload.clone()]))
}

fn infer_core_get_in_return_type(call_expr: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let base_arg = call_expr.get(1)?;
  let path_arg = call_expr.get(2)?;
  let path_items = extract_literal_list_items(path_arg)?;
  let mut current_type = resolve_type_value(base_arg, scope_types)?;

  if path_items.is_empty() {
    return Some(core_get_in_result_type(current_type));
  }

  for key in path_items {
    // A path API must not become an alternate, Option-producing Struct field
    // accessor. Stop inference at the same boundary that preprocessing and the
    // runtime reject, so adding/removing type evidence never changes get-in's
    // contract.
    if is_struct_lookup_boundary(current_type.as_ref()) {
      return None;
    }
    current_type = infer_lookup_payload_type_from_type(current_type.as_ref(), Some(key))?;
  }

  Some(core_get_in_result_type(current_type))
}

/// `dissoc-in` on a Map keeps the root Map contract when the literal path is
/// non-empty. A one-step path is `dissoc`. A longer path re-associates the
/// existing first key with the nested result: a missing key reaches `dissoc`
/// or `assoc` on nil, which raises, so a returned value always stores the
/// nested result under a key already present in the Map. The nested result
/// must therefore be proven for the value type: an open `Dynamic` value, or a
/// nested Map handled by the same rule. Other payload families, dynamic paths
/// and the empty path keep the open public contract.
fn infer_core_dissoc_in_return_type(call_expr: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if call_expr.len() != 3 {
    return None;
  }
  let base_type = resolve_type_value(call_expr.get(1)?, scope_types)?;
  let path_items = extract_literal_list_items(call_expr.get(2)?)?;
  dissoc_in_preserves_map(base_type.as_ref(), path_items.len()).then_some(base_type)
}

fn dissoc_in_preserves_map(current_type: &CalcitTypeAnnotation, path_len: usize) -> bool {
  let CalcitTypeAnnotation::Map(_, value_type) = current_type else {
    return false;
  };
  match path_len {
    0 => false,
    1 => true,
    _ => matches!(value_type.as_ref(), CalcitTypeAnnotation::Dynamic) || dissoc_in_preserves_map(value_type.as_ref(), path_len - 1),
  }
}

/// Public `get-in` reports absence and shape failures through `PathError`.
fn core_get_in_result_type(payload: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  core_type_ref("Result", vec![payload, core_type_ref("PathError", vec![])])
}

fn is_struct_lookup_boundary(type_info: &CalcitTypeAnnotation) -> bool {
  type_info.resolve_to_struct().is_some()
    || matches!(
      type_info,
      CalcitTypeAnnotation::Custom(value)
        if matches!(value.as_ref(), Calcit::Tag(tag) if matches!(tag.ref_str().trim_start_matches(':'), "record" | "struct"))
    )
}

/// Return the first literal path segment that would enter a Struct. Public
/// path APIs use this to stop before nominal fields and keep required field
/// access visible in source.
pub(super) fn find_struct_lookup_in_literal_path(base_type: &CalcitTypeAnnotation, path_arg: &Calcit) -> Option<(usize, Calcit)> {
  let path_items = extract_literal_list_items(path_arg)?;
  let mut current_type = Arc::new(base_type.to_owned());

  for (index, key) in path_items.into_iter().enumerate() {
    if is_struct_lookup_boundary(current_type.as_ref()) {
      return Some((index, key.to_owned()));
    }
    current_type = infer_lookup_payload_type_from_type(current_type.as_ref(), Some(key))?;
  }
  None
}

/// Return a non-empty literal lookup path when every receiver needed for a
/// further hop remains statically known. The final payload may be Dynamic
/// because it is returned rather than traversed. A Struct boundary always
/// stays on the public fallback. Generated `get` calls also need independent
/// key evidence: a path lookup must not specialize the caller's Map key slot.
pub(super) fn fully_typed_literal_lookup_path(
  base_type: &CalcitTypeAnnotation,
  path_arg: &Calcit,
  scope_types: &ScopeTypes,
) -> Option<Vec<Calcit>> {
  let path_items = extract_literal_list_items(path_arg)?;
  if path_items.is_empty() || matches!(base_type, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn) {
    return None;
  }

  let mut current_type = Arc::new(base_type.to_owned());
  for key in &path_items {
    let expanded_current = CalcitTypeAnnotation::expand_schema_alias(&current_type);
    if is_struct_lookup_boundary(expanded_current.as_ref())
      || matches!(
        expanded_current.as_ref(),
        CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn
      )
    {
      return None;
    }
    let expected_key = match expanded_current.as_ref() {
      CalcitTypeAnnotation::Map(key_type, _) if matches!(key_type.as_ref(), CalcitTypeAnnotation::Never) => None,
      CalcitTypeAnnotation::Map(key_type, _) => Some(key_type.clone()),
      CalcitTypeAnnotation::String
      | CalcitTypeAnnotation::List(_)
      | CalcitTypeAnnotation::Tuple(_)
      | CalcitTypeAnnotation::Enum(..) => Some(Arc::new(CalcitTypeAnnotation::Number)),
      other if other.resolve_to_enum().is_some() => Some(Arc::new(CalcitTypeAnnotation::Number)),
      _ => None,
    };
    if let Some(expected_key) = expected_key {
      let actual_key = resolve_type_value(key, scope_types)?;
      let mut proof = scope_types.call_type_proof(&[], std::slice::from_ref(&expected_key), std::slice::from_ref(&actual_key));
      if !proof.prove(actual_key.as_ref(), expected_key.as_ref()).is_proven() {
        return None;
      }
    }
    current_type = infer_lookup_payload_type_from_type(expanded_current.as_ref(), Some(key))?;
  }

  Some(path_items.into_iter().cloned().collect())
}

/// The first expansion phase limits `assoc-in` to map-only chains. Missing map
/// entries are also represented by fresh maps, which means direct map
/// primitives preserve the public construction behavior. The final payload
/// must also be non-Dynamic; lists, strings and enum payloads need a
/// mixed-container lowering and stay on the fallback.
pub(super) fn fully_typed_literal_assoc_path(base_type: &CalcitTypeAnnotation, path_arg: &Calcit) -> Option<Vec<Calcit>> {
  let path_items = extract_literal_list_items(path_arg)?;
  if path_items.is_empty() {
    return None;
  }

  let mut current_type = Arc::new(base_type.to_owned());
  for key in &path_items {
    if !matches!(current_type.as_ref(), CalcitTypeAnnotation::Map(_, _)) {
      return None;
    }
    current_type = infer_lookup_payload_type_from_type(current_type.as_ref(), Some(key))?;
  }

  (!matches!(current_type.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn))
    .then(|| path_items.into_iter().cloned().collect())
}

fn infer_lookup_payload_type_from_type(
  base_type: &CalcitTypeAnnotation,
  key_arg: Option<&Calcit>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  match base_type {
    CalcitTypeAnnotation::List(element_type) => Some(element_type.clone()),
    CalcitTypeAnnotation::Map(_, value_type) => Some(value_type.clone()),
    CalcitTypeAnnotation::String => Some(tag_annotation("string")),
    CalcitTypeAnnotation::Enum(_, _) => Some(calcit::DYNAMIC_TYPE.clone()),
    CalcitTypeAnnotation::Struct(_, _) | CalcitTypeAnnotation::TypeRef(_, _) => {
      if let Some(field_name) = key_arg.and_then(extract_field_name)
        && let Some(field_type) = resolve_struct_field_type(base_type, field_name)
      {
        // A statically known struct field is always present. Preserve its
        // declared type instead of applying the conservative map lookup rule.
        return Some(field_type);
      }
      Some(calcit::DYNAMIC_TYPE.clone())
    }
    _ => None,
  }
}

/// Nominal `calcit.core/Option<T>`, the result type of absence-returning primitives (#1554).
fn core_option_type(inner: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  CalcitTypeAnnotation::core_option_type(inner)
}

fn wrap_optional_type(inner: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  match inner.as_ref() {
    CalcitTypeAnnotation::Nullable(_, NullableOrigin::Inferred) => inner,
    _ => Arc::new(CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred)),
  }
}

fn js_host_value_type() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::JsObject)
}

fn js_nullish_host_value_type() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Nullable(js_host_value_type(), NullableOrigin::JsHost))
}

/// Shared compiler signature for variadic JS value-constructor intrinsics whose
/// return type is always an opaque `JsObject` across fixed calls, spread calls,
/// and CLI `query` metadata (#1243).
pub fn special_js_intrinsic_signature(name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  match name {
    "js-array" | "&js-object" => Some(Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![Arc::new(CalcitTypeAnnotation::Variadic(calcit::DYNAMIC_TYPE.clone()))],
      js_host_value_type(),
    ))),
    _ => None,
  }
}

fn infer_external_field_type(base_type: &CalcitTypeAnnotation, key_arg: Option<&Calcit>) -> Option<Arc<CalcitTypeAnnotation>> {
  let field_name = key_arg.and_then(extract_field_name)?;
  let traits = trait_list_from_type(base_type)?;
  let (trait_def, field_type) = find_trait_field_type(&traits, field_name)?;
  trait_is_external_object(trait_def).then(|| field_type.clone())
}

fn infer_js_ffi_call_return_type(name: &str, call_expr: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  match name {
    // JavaScript's `typeof` operator always produces one of the specified
    // string tags. Unlike arbitrary host calls, its result is neither opaque
    // nor nullish, even when the inspected value is null or undefined.
    "js/typeof" => Some(tag_annotation("string")),
    // JavaScript indexed/property reads may yield `undefined` or `null`. Keep
    // the raw host value opaque as well as nullable so a nil check alone does
    // not silently prove that it is a Calcit Number/String/etc.
    "js-get" => {
      let field_type = call_expr
        .get(1)
        .and_then(|base| resolve_type_value(base, scope_types))
        .and_then(|base_type| infer_external_field_type(base_type.as_ref(), call_expr.get(2)));
      Some(
        field_type
          .map(|field_type| Arc::new(CalcitTypeAnnotation::Nullable(field_type, NullableOrigin::JsHost)))
          .unwrap_or_else(js_nullish_host_value_type),
      )
    }
    "aget" => Some(js_nullish_host_value_type()),
    // Assignment expressions evaluate to the assigned value in JavaScript.
    "aset" | "js-set" => call_expr
      .get(3)
      .and_then(|value| resolve_type_value(value, scope_types))
      .or_else(|| Some(js_host_value_type())),
    "js-delete" | "exists?" | "instance?" => Some(tag_annotation("bool")),
    "&js-object" | "js-array" => special_js_intrinsic_signature(name)
      .as_deref()
      .and_then(|annotation| annotation.as_function().map(|sig| sig.return_type.clone())),
    "new" => Some(js_host_value_type()),
    _ if name.starts_with("js/") => Some(js_nullish_host_value_type()),
    _ => None,
  }
}

pub(super) fn extract_literal_list_items(form: &Calcit) -> Option<Vec<&Calcit>> {
  literal_list_members(form, false)
}

fn literal_list_members(form: &Calcit, allow_spread_wrapper: bool) -> Option<Vec<&Calcit>> {
  let Calcit::List(items) = form else {
    return None;
  };

  let mut members = items.iter();
  let head = members.next()?;
  let head = if allow_spread_wrapper && matches!(head, Calcit::Syntax(CalcitSyntax::CallSpread, _)) {
    members.next()?
  } else {
    head
  };
  let is_list_literal = matches!(head, Calcit::Proc(CalcitProc::List))
    || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "[]")
    || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == calcit::CORE_NS && &**def == "[]");

  if !is_list_literal {
    return None;
  }

  Some(members.collect())
}

/// Expand only source-owned literal spreads without evaluating any expression.
pub(super) fn expand_literal_call_arguments(args: &CalcitList) -> Result<CalcitList, Option<&Calcit>> {
  let mut expanded = Vec::new();
  let mut arguments = args.iter().collect::<Vec<_>>();
  arguments.reverse();
  while let Some(argument) = arguments.pop() {
    if !matches!(argument, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      expanded.push(argument.clone());
      continue;
    }
    let operand = arguments.pop();
    let items = operand.and_then(|form| literal_list_members(form, true)).ok_or(operand)?;
    // Nested constructor spreads retain their source-owned members. Inspect
    // them iteratively in evaluation order, without evaluating runtime lists.
    arguments.extend(items.into_iter().rev());
  }
  Ok(CalcitList::from(expanded.as_slice()))
}

// ---------------------------------------------------------------------------
// Main synthesis: infer_type_from_expr
// ---------------------------------------------------------------------------

/// Infer type from an expression (for &let bindings)
/// Supports:
/// - Literals (number, string, bool, nil)
/// - Proc calls with known return types
/// - Function calls with return-type annotations
/// - Nested &let expressions (returns type of final expression)
/// - Local variables (reads from type_info field)
pub(crate) fn infer_type_from_expr(expr: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let annotation = infer_expression_type(expr, scope_types)?;
  let arguments = match annotation.as_ref() {
    CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args)
      if args.iter().any(|arg| matches!(arg.as_ref(), CalcitTypeAnnotation::Dynamic)) =>
    {
      args
    }
    _ => return Some(annotation),
  };
  let Some(definition) = annotation.resolve_to_enum() else {
    return Some(annotation);
  };
  let Some(used) = enum_constructor_type_participation(expr, &definition, scope_types) else {
    return Some(annotation);
  };
  if definition.generics().len() != arguments.len() {
    return Some(annotation);
  }
  let completed = arguments
    .iter()
    .zip(definition.generics())
    .map(|(actual, name)| {
      if matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic) && !used.contains(name) {
        crate::calcit::type_annotation::NEVER_TYPE.clone()
      } else {
        actual.clone()
      }
    })
    .collect();
  Some(Arc::new(match annotation.as_ref() {
    CalcitTypeAnnotation::Enum(definition, _) => CalcitTypeAnnotation::Enum(definition.clone(), Arc::new(completed)),
    CalcitTypeAnnotation::TypeRef(name, _) => CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(completed)),
    _ => unreachable!(),
  }))
}

fn infer_local_or_registered_call_return_type(
  head: &Calcit,
  xs: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let type_ann = infer_expression_type(head, scope_types)?;
  if let Some(fn_type) = type_ann.resolve_to_nonoptional_fn() {
    let returned = resolve_generic_return_type_parts(
      &fn_type.generics,
      &fn_type.arg_types,
      fn_type.rest_type.as_ref(),
      &fn_type.return_type,
      xs.iter().skip(1),
      scope_types,
    )
    .or_else(|| (fn_type.generics.is_empty() || !fn_type.return_type.contains_type_var()).then(|| fn_type.return_type.clone()))?;
    Some(invocation_return_type(&fn_type, returned, false))
  } else {
    if xs.len() == 2 && matches!(xs.get(1), Some(Calcit::Tag(_))) && type_ann.resolve_to_struct().is_some() {
      return None;
    }
    match type_ann.as_ref() {
      CalcitTypeAnnotation::DynFn => Some(calcit::DYNAMIC_TYPE.clone()),
      _ => Some(type_ann.clone()),
    }
  }
}

fn infer_expression_type(expr: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  match expr {
    // Literal types
    Calcit::Number(_) => Some(tag_annotation("number")),
    Calcit::Str(_) => Some(tag_annotation("string")),
    Calcit::Bool(_) => Some(tag_annotation("bool")),
    Calcit::Nil => Some(tag_annotation("nil")),
    Calcit::Unit => Some(tag_annotation("unit")),
    Calcit::Tag(_) => Some(tag_annotation("tag")),
    Calcit::Map(values) => Some(Arc::new(CalcitTypeAnnotation::Map(
      infer_homogeneous_type(values.iter().map(|(key, _)| key), scope_types),
      infer_homogeneous_type(values.iter().map(|(_, value)| value), scope_types),
    ))),
    Calcit::Set(values) => Some(Arc::new(CalcitTypeAnnotation::Set(infer_homogeneous_type(
      values.iter(),
      scope_types,
    )))),
    Calcit::Enum(enum_value) => match &enum_value.sum_type {
      Some(enum_def) => Some(Arc::new(CalcitTypeAnnotation::enum_type(enum_def.clone()))),
      None => Some(calcit::DYNAMIC_TYPE.clone()),
    },
    Calcit::Struct(struct_value) => Some(infer_struct_value_annotation(struct_value, scope_types)),
    Calcit::StructDef(struct_def) => Some(Arc::new(CalcitTypeAnnotation::StructDef(struct_def.to_owned()))),
    Calcit::EnumDef(enum_def) => Some(Arc::new(CalcitTypeAnnotation::EnumDef(enum_def.to_owned()))),
    Calcit::UnionDef(_) => Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("union-def"))))),
    Calcit::Trait(trait_def) => Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Trait(
      trait_def.to_owned(),
    ))))),
    // Impl values carry useful compile-time method metadata. `Custom` is the
    // existing annotation representation for first-class runtime metadata;
    // keeping the concrete value here is strictly more precise than `:impl`.
    Calcit::Impl(impl_def) => Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Impl(impl_def.to_owned()))))),
    Calcit::Ref(..) => Some(Arc::new(CalcitTypeAnnotation::Ref(
      calcit::DYNAMIC_TYPE.clone(),
      calcit::FnOpenReasonNote(None),
    ))),
    Calcit::Buffer(_) => Some(Arc::new(CalcitTypeAnnotation::Buffer)),
    Calcit::BufList(_) => Some(Arc::new(CalcitTypeAnnotation::BufList)),
    Calcit::CirruQuote(_) => Some(Arc::new(CalcitTypeAnnotation::CirruQuote)),
    Calcit::Method(_, calcit::MethodKind::Invoke(_)) => Some(Arc::new(CalcitTypeAnnotation::Method)),
    Calcit::Fn { info, .. } => Some(resolve_namespace_type_refs_for_body(
      Arc::new(CalcitTypeAnnotation::from_calcit_fn(info)),
      &info.def_ns,
    )),
    Calcit::Proc(proc) => proc
      .get_type_signature()
      .map(|signature| {
        Arc::new(CalcitTypeAnnotation::from_proc_parts(
          signature.arg_types.clone(),
          signature.return_type.clone(),
          proc.arity(),
        ))
      })
      .or_else(|| Some(tag_annotation("fn"))),
    Calcit::Registered(name) => {
      let descriptor = builtins::registered_proc_descriptor(name)?;
      let signature = descriptor.type_signature?;
      Some(Arc::new(CalcitTypeAnnotation::from_proc_parts(
        signature.arg_types,
        signature.return_type,
        Some(calcit::ProcArity {
          min: descriptor.arity_min,
          max: descriptor.arity_max,
        }),
      )))
    }

    Calcit::Import(CalcitImport { info, .. }) if matches!(info.as_ref(), ImportInfo::JsDefault { .. }) => Some(js_host_value_type()),
    Calcit::Import(CalcitImport { ns, def, .. }) => infer_definition_value_type(ns, def),
    Calcit::Symbol { sym, .. } if sym.starts_with("js/") => Some(js_nullish_host_value_type()),
    Calcit::Symbol { sym, info, .. } => scope_types
      .get(sym)
      .cloned()
      .or_else(|| infer_definition_value_type(&info.at_ns, sym)),
    Calcit::RawCode(..) => Some(js_nullish_host_value_type()),

    // Local variable: read type_info
    Calcit::Local(local) => Some(local.type_info.clone()),

    // List/vector literal or expressions
    Calcit::List(xs) if xs.is_empty() => Some(tag_annotation("list")),

    // Function call or Proc call or special forms
    Calcit::List(xs) => {
      let head = xs.first()?;
      if xs.len() == 2
        && !matches!(head, Calcit::Syntax(..))
        && let Some(Calcit::Tag(field_tag)) = xs.get(1)
        && let Some(field_type) = infer_struct_field_type(head, field_tag.ref_str(), scope_types)
      {
        return Some(field_type);
      }
      match head {
        Calcit::Syntax(CalcitSyntax::CallSpread, _) => {
          let callable = xs.get(1)?;
          let arguments = xs.drop_left().drop_left();
          if let Ok(expanded) = expand_literal_call_arguments(&arguments) {
            return infer_type_from_expr(&Calcit::from(expanded.push_left(callable.clone())), scope_types);
          }
          if matches!(
            callable,
            Calcit::Method(_, calcit::MethodKind::Invoke(_) | calcit::MethodKind::ExternalInvoke(_))
              | Calcit::Proc(CalcitProc::NativeTraitCall)
          ) {
            return infer_type_from_expr(&Calcit::from(arguments.push_left(callable.clone())), scope_types);
          }
          // Shared variadic JS intrinsics (`js-array`, `&js-object`) have the same opaque
          // `JsObject` result for fixed and spread calls. Reuse the rest-call proof for
          // the List operand; its length and members do not establish any stronger host
          // contract, and shadowed local bindings still hit `_` (`Calcit::Local`).
          let annotation = match callable {
            Calcit::Symbol { sym, .. } => {
              special_js_intrinsic_signature(sym.as_ref()).or_else(|| resolve_type_value(callable, scope_types))?
            }
            _ => resolve_type_value(callable, scope_types)?,
          };
          let CalcitTypeAnnotation::Fn(signature) = annotation.as_ref() else {
            return None;
          };
          let (projected, contract) = super::typed_rest_spread_contract(signature, &arguments)?;
          let actual_types = projected
            .iter()
            .map(|argument| resolve_type_value(argument, scope_types))
            .collect::<Option<Vec<_>>>()?;
          let mut expected_types = contract.arg_types.clone();
          expected_types.push(contract.return_type.clone());
          let mut call_proof = scope_types
            .call_type_proof(&contract.generics, &expected_types, &actual_types)
            .with_where_bounds(&contract.where_bounds);
          prepare_generic_call_inputs(
            &mut call_proof,
            &contract.generics,
            &contract.arg_types,
            contract.rest_type.as_ref(),
            projected
              .iter()
              .zip(&actual_types)
              .zip(&contract.arg_types)
              .map(|((argument, actual), expected)| (argument, actual.as_ref(), expected.as_ref())),
          );
          for (argument, expected) in projected.iter().zip(&contract.arg_types) {
            if !call_proof
              .prove(resolve_type_value(argument, scope_types)?.as_ref(), expected)
              .is_proven()
            {
              return None;
            }
          }
          let logical_return = call_proof.result(&contract.return_type)?;
          Some(invocation_return_type(&contract, logical_return, false))
        }
        // Hints refine the surrounding function or a local binding, but the
        // hint expression itself returns Unit; it never wraps a function value.
        Calcit::Syntax(CalcitSyntax::HintFn, _) => Some(tag_annotation("unit")),

        // A quoted symbol literal such as `'b` evaluates to that Symbol value
        // on every backend, so it is literal evidence for `Symbol`.
        Calcit::Syntax(CalcitSyntax::Quote, _) if xs.len() == 2 && matches!(xs.get(1), Some(Calcit::Symbol { .. })) => {
          Some(Arc::new(CalcitTypeAnnotation::Symbol))
        }
        Calcit::Syntax(CalcitSyntax::Gensym, _) => Some(Arc::new(CalcitTypeAnnotation::Symbol)),
        Calcit::Syntax(CalcitSyntax::Quasiquote, _) => xs.get(1).and_then(|template| infer_quasiquote_type(template, scope_types)),

        // &let expression: infer from final expression (last element)
        Calcit::Syntax(CalcitSyntax::CoreLet, _) => {
          // &let has format: (&let (binding) body...)
          // The last element is the return value
          if xs.len() > 1 {
            resolve_type_value(&xs[xs.len() - 1], &core_let_scope(xs, scope_types))
          } else {
            None
          }
        }
        Calcit::Syntax(CalcitSyntax::If, _) => infer_if_return_type(xs, scope_types),
        Calcit::Syntax(CalcitSyntax::Try, _) => infer_try_return_type(xs, scope_types),
        Calcit::Syntax(CalcitSyntax::Match, _) => infer_match_return_type(xs, scope_types),

        // A preprocessed function remains a syntax list until runtime construction. Preserve an
        // explicit body `hint-fn` as its static value type; without a schema we only know that the
        // value is callable and deliberately keep its argument/return details dynamic.
        Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::Defmacro | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _) => {
          Some(infer_preprocessed_function_type(xs))
        }

        // A `defref` expression evaluates to the reference that it defines.
        // Preserve the initializer type so imported atoms and receiver-first
        // `.deref` calls do not lose `Ref<T>` at the definition boundary.
        Calcit::Syntax(CalcitSyntax::Defref, _) => xs
          .get(2)
          .and_then(|initial_value| infer_type_from_expr(initial_value, scope_types))
          .map(|initial_type| Arc::new(CalcitTypeAnnotation::Ref(initial_type, calcit::FnOpenReasonNote(None)))),

        // reset! evaluates the target first and returns the assigned value,
        // not Unit or the target's declared payload. Resolve the input through
        // the normal evidence path so an unsafe cast cannot prove itself.
        Calcit::Syntax(CalcitSyntax::Reset, _) if xs.len() == 3 => {
          if expression_definitely_diverges(&xs[1]) || expression_definitely_diverges(&xs[2]) {
            return Some(crate::calcit::type_annotation::NEVER_TYPE.clone());
          }
          if let Some(target_type) = resolve_type_value(&xs[1], scope_types)
            && matches!(target_type.as_ref(), CalcitTypeAnnotation::Never)
          {
            return Some(target_type);
          }
          resolve_type_value(&xs[2], scope_types)
        }

        // Assertion and coercion type expressions have no local generics, so names are concrete refs.
        // `assert-type` is erased for local bindings during preprocessing, but when it wraps an
        // arbitrary expression (notably on the right-hand side of `let`) the expression must keep
        // its declared type for the new local binding and later field/method checks.
        // A trusted coercion changes the ordinary static contract, but it is
        // not independent evidence in a proof audit. Retain the input evidence
        // so locals and producer returns cannot lend the cast its own proof.
        // Inside a lexical `:js-ffi` adapter a coercion to a host handle type is
        // the documented boundary for shapes `js-cast` cannot check; the strict
        // workflow reports it as a retained FFI boundary. Calcit data such as a
        // String stays checkable and still needs its own decoder. Inside a
        // lexical `:erased-cache` adapter the coercion is the declared restore
        // point of a cache that erased the value's type, so its target is the
        // contract; the quality gate still counts every such coercion.
        Calcit::Syntax(CalcitSyntax::UnsafeCoerce, _)
          if super::REQUIRE_ASSERTION_PROOF.with(std::cell::Cell::get)
            && !(super::js_ffi::current_function_has_js_ffi_feature() && unsafe_coerce_targets_host_handle(xs.get(2)))
            && !super::js_ffi::current_function_has_erased_cache_feature() =>
        {
          xs.get(1).and_then(|input| resolve_type_value(input, scope_types))
        }
        Calcit::Syntax(CalcitSyntax::AssertType | CalcitSyntax::UnsafeCoerce | CalcitSyntax::JsCast, _) => xs
          .get(2)
          .map(|form| {
            let lexical_generics =
              crate::calcit::type_annotation::free_type_variable_names(&scope_types.values().cloned().collect::<Vec<_>>());
            let desugared = if matches!(form, Calcit::Trait(_)) {
              None
            } else {
              crate::calcit::type_expr::desugar_quoted_form(form)
                .or_else(|| crate::calcit::type_expr::desugar_bare_form(form))
                .and_then(Result::ok)
            };
            let parsed_form = desugared.as_ref().unwrap_or(form);
            CalcitTypeAnnotation::parse_type_annotation_form_with_generics(parsed_form, &lexical_generics)
          })
          .map(resolve_program_trait_refs_for_body),

        Calcit::Syntax(CalcitSyntax::TryJsCast, _) => xs.get(2).map(|form| {
          let lexical_generics =
            crate::calcit::type_annotation::free_type_variable_names(&scope_types.values().cloned().collect::<Vec<_>>());
          let desugared = if matches!(form, Calcit::Trait(_)) {
            None
          } else {
            crate::calcit::type_expr::desugar_quoted_form(form)
              .or_else(|| crate::calcit::type_expr::desugar_bare_form(form))
              .and_then(Result::ok)
          };
          let parsed_form = desugared.as_ref().unwrap_or(form);
          let target = resolve_program_trait_refs_for_body(CalcitTypeAnnotation::parse_type_annotation_form_with_generics(
            parsed_form,
            &lexical_generics,
          ));
          Arc::new(CalcitTypeAnnotation::TypeRef(
            Arc::from("calcit.core/Option"),
            Arc::new(vec![target]),
          ))
        }),

        Calcit::Syntax(CalcitSyntax::TryJs, _) => {
          let ok_ty = xs
            .get(1)
            .and_then(|body| infer_type_from_expr(body, scope_types))
            .unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
          Some(Arc::new(CalcitTypeAnnotation::TypeRef(
            Arc::from("calcit.core/Result"),
            Arc::new(vec![ok_ty, Arc::new(CalcitTypeAnnotation::String)]),
          )))
        }

        Calcit::Syntax(CalcitSyntax::ParseCirruEdnAs | CalcitSyntax::DecodeMapAs, _) => xs.get(2).map(|form| {
          let desugared = crate::calcit::type_expr::desugar_quoted_form(form)
            .or_else(|| crate::calcit::type_expr::desugar_bare_form(form))
            .and_then(Result::ok);
          CalcitTypeAnnotation::parse_type_annotation_form_with_generics(desugared.as_ref().unwrap_or(form), &[])
        }),

        Calcit::Syntax(CalcitSyntax::TryParseCirruEdnAs | CalcitSyntax::TryDecodeMapAs, _) => xs.get(2).map(|form| {
          let desugared = crate::calcit::type_expr::desugar_quoted_form(form)
            .or_else(|| crate::calcit::type_expr::desugar_bare_form(form))
            .and_then(Result::ok);
          let target = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(desugared.as_ref().unwrap_or(form), &[]);
          Arc::new(CalcitTypeAnnotation::TypeRef(
            Arc::from("calcit.core/Result"),
            Arc::new(vec![target, Arc::new(CalcitTypeAnnotation::String)]),
          ))
        }),

        Calcit::Syntax(CalcitSyntax::AnyBox, _) => Some(Arc::new(CalcitTypeAnnotation::Any)),

        Calcit::Syntax(CalcitSyntax::AnyDowncast, _) => xs.get(2).map(|form| {
          let lowered = xs.get(3).and_then(calcit::CompiledAnyTypeId::from_calcit_handle).is_some();
          let target = if lowered {
            super::resolve_type_form_in_scope(form, form, &[], scope_types)
          } else {
            let desugared = crate::calcit::type_expr::desugar_quoted_form(form)
              .or_else(|| crate::calcit::type_expr::desugar_bare_form(form))
              .and_then(Result::ok);
            let parsed_form = desugared.as_ref().unwrap_or(form);
            super::resolve_type_form_in_scope(parsed_form, parsed_form, &[], scope_types)
          };
          let normalized = CalcitTypeAnnotation::normalize_any_downcast_target(&target);
          Arc::new(CalcitTypeAnnotation::TypeRef(
            Arc::from("calcit.core/Option"),
            Arc::new(vec![normalized]),
          ))
        }),

        Calcit::Syntax(CalcitSyntax::DynBox, _) => xs.get(2).and_then(|trait_form| match trait_form {
          Calcit::Trait(trait_def) => Some(Arc::new(CalcitTypeAnnotation::DynTrait(trait_def.clone()))),
          Calcit::Import(import) => lookup_source_backed_trait_def(&import.ns, &import.def)
            .map(|trait_def| Arc::new(trait_def.with_definition_ref(&import.ns, &import.def)))
            .or_else(
              || match resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
                Some(Calcit::Trait(trait_def)) => Some(trait_def),
                _ => None,
              },
            )
            .map(|trait_def| Arc::new(CalcitTypeAnnotation::DynTrait(trait_def))),
          Calcit::Local(local) => scope_types.type_reference(&local.sym).and_then(|ann| match ann.as_ref() {
            CalcitTypeAnnotation::Trait(trait_def) => Some(Arc::new(CalcitTypeAnnotation::DynTrait(trait_def.clone()))),
            _ => None,
          }),
          Calcit::Symbol { sym, info, .. } => scope_types
            .type_reference(sym)
            .and_then(|ann| match ann.as_ref() {
              CalcitTypeAnnotation::Trait(trait_def) => Some(Arc::new(CalcitTypeAnnotation::DynTrait(trait_def.clone()))),
              _ => None,
            })
            .or_else(|| {
              let (ns, def) = super::resolve_trait_reference_target(trait_form, &info.at_ns)?;
              lookup_source_backed_trait_def(&ns, &def)
                .map(|trait_def| Arc::new(CalcitTypeAnnotation::DynTrait(Arc::new(trait_def.with_definition_ref(&ns, &def)))))
            }),
          _ => None,
        }),

        // Local variable as head (function call)
        // If it aliases a core indexed accessor or has a function type, return its return type
        Calcit::Local(local) => {
          if let Some(Calcit::Fn { info, .. }) = super::explicit_open::static_callee(local, scope_types)
            && info.def_ns.as_ref() == calcit::CORE_NS
            && matches!(
              info.name.as_ref(),
              "get"
                | "nth"
                | "first"
                | "last"
                | "filter"
                | "map"
                | "includes?"
                | "any?"
                | "every?"
                | "each"
                | "assoc"
                | "update"
                | "dissoc"
            )
            && let Some(inferred) = infer_return_type_from_compiled_callable(&info.def_ns, &info.name, xs, scope_types)
          {
            return Some(inferred);
          }
          infer_local_or_registered_call_return_type(head, xs, scope_types)
        }
        Calcit::Registered(_) => infer_local_or_registered_call_return_type(head, xs, scope_types),

        // Proc call: check if proc has return_type
        Calcit::Proc(proc) => infer_proc_call_return_type(proc, xs, scope_types),

        // Import: could be a function, try to get its return type
        Calcit::Import(CalcitImport { ns, def, .. }) => {
          if matches!(ns.as_ref(), calcit::CORE_NS | crate::ffi_boundary::JS_FFI_NS) && def.as_ref() == "js-await" {
            return xs
              .get(1)
              .and_then(|value| resolve_type_value(value, scope_types))
              .map(awaited_async_value);
          }
          if &**ns == calcit::CORE_NS
            && (&**def == "record-get" || &**def == "&struct:get")
            && let Some(field_type) = infer_struct_get_type(xs, scope_types)
          {
            return Some(field_type);
          }
          infer_return_type_from_compiled_callable(ns, def, xs, scope_types)
        }

        // Symbol: might be a function reference before preprocessing
        // Try to resolve it and get the return type
        Calcit::Symbol { sym, info, .. } => {
          if sym.as_ref() == "js-await" {
            return xs
              .get(1)
              .and_then(|value| resolve_type_value(value, scope_types))
              .map(awaited_async_value);
          }
          if let Some(inferred) = infer_js_ffi_call_return_type(sym, xs, scope_types) {
            return Some(inferred);
          }

          if let Some(inferred) = infer_return_type_from_compiled_callable(&info.at_ns, sym, xs, scope_types) {
            return Some(inferred);
          }

          if let Some(code) = program::lookup_def_code(&info.at_ns, sym)
            && let Calcit::List(xs) = code
            && let Some(Calcit::Symbol { sym, .. }) = xs.first()
            && sym.as_ref() == "defn"
            && let Some(ret_type) = xs.get(3)
            && matches!(ret_type, Calcit::Tag(_))
          {
            return Some(CalcitTypeAnnotation::parse_type_annotation_form(ret_type));
          }
          None
        }

        Calcit::RawCode(calcit::RawCodeType::Js, code) if code.as_ref() == "typeof" => Some(tag_annotation("string")),
        Calcit::RawCode(..) => Some(js_nullish_host_value_type()),

        // Direct Fn call: return the function's return type
        Calcit::Fn { info, .. } => {
          if info.def_ns.as_ref() == calcit::CORE_NS
            && info.name.as_ref() == "&list:map"
            && let Some(receiver) = xs.get(1)
            && let Some(receiver_type) = resolve_type_value(receiver, scope_types)
            && let receiver_type = CalcitTypeAnnotation::expand_schema_alias(&receiver_type)
            && let CalcitTypeAnnotation::Tuple(slots) = receiver_type.as_ref()
            && CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_some()
            && let Some(mapped) = infer_return_type_from_compiled_callable(&info.def_ns, "map", xs, scope_types)
            && matches!(mapped.as_ref(), CalcitTypeAnnotation::Tuple(_))
          {
            return Some(mapped);
          }
          if info.def_ns.as_ref() == calcit::CORE_NS
            && let Some(contract) = resolve_checked_call_contract(&info.def_ns, &info.name, &xs.drop_left(), scope_types)
            && contract_return_captures_only_inputs(&contract.return_type, xs.iter().skip(1), scope_types)
          {
            return Some(contract.return_type);
          }
          if info.def_ns.as_ref() == calcit::CORE_NS
            && let Some(inferred) = infer_core_nominal_absence_return_type(info.name.as_ref(), xs, scope_types)
          {
            return Some(inferred);
          }
          if !info.def_ns.is_empty()
            && !info.name.is_empty()
            && let schema = resolve_namespace_type_refs_for_body(lookup_definition_value_schema(&info.def_ns, &info.name), &info.def_ns)
            && let CalcitTypeAnnotation::Fn(fn_annot) = schema.as_ref()
            && !fn_annot.cases.is_empty()
            && let call_args = xs.drop_left()
            && let Some(case) = select_fn_case(fn_annot, &info.def_ns, &call_args, scope_types)
              .filter(|case| case_args_proven_for_return(case, &info.def_ns, &call_args, scope_types))
            && let Some(resolved) = resolve_generic_return_type_parts(
              case.generics.as_ref(),
              &case.arg_types,
              case.rest_type.as_ref(),
              &case.return_type,
              xs.iter().skip(1),
              scope_types,
            )
            .or_else(|| (!case.return_type.contains_type_var()).then(|| case.return_type.clone()))
          {
            return Some(invocation_return_type(
              fn_annot,
              resolved,
              definition_marks_async(&info.def_ns, &info.name),
            ));
          }
          if info.return_type.contains_type_var()
            && let Some(resolved) = resolve_generic_return_type(info, xs.iter().skip(1), scope_types)
          {
            return Some(if definition_marks_async(&info.def_ns, &info.name) {
              pending_async_value(resolved)
            } else {
              resolved
            });
          }
          Some(if definition_marks_async(&info.def_ns, &info.name) {
            pending_async_value(info.return_type.clone())
          } else {
            info.return_type.clone()
          })
        }

        // Typed method invocation: resolve the selected trait signature and
        // substitute receiver/argument types into its generic return type.
        Calcit::Method(_, calcit::MethodKind::Invoke(_) | calcit::MethodKind::ExternalInvoke(_)) => {
          let arguments = xs.drop_left();
          let signature = method_call_signature(head, &arguments, scope_types)?;
          Some(infer_typed_method_result(&signature, arguments.iter(), scope_types))
        }

        // Method access: infer struct field type when available
        Calcit::Method(
          field_name,
          calcit::MethodKind::Access
          | calcit::MethodKind::TagAccess
          | calcit::MethodKind::ExternalAccess(_)
          | calcit::MethodKind::ExternalGet(_),
        ) => {
          if let Some(receiver) = xs.get(1)
            && let Some(field_type) = infer_struct_field_type(receiver, field_name.as_ref(), scope_types)
          {
            return Some(field_type);
          }
          if let Some(receiver) = xs.get(1)
            && let Some(receiver_type) = resolve_type_value(receiver, scope_types)
            && let Some(traits) = super::trait_list_for_receiver(receiver_type.as_ref(), scope_types)
            && let Some((trait_def, field_type)) = find_trait_field_type(&traits, field_name.as_ref())
            && trait_is_external_object(trait_def)
          {
            return Some(if matches!(head, Calcit::Method(_, calcit::MethodKind::ExternalGet(_))) {
              Arc::new(CalcitTypeAnnotation::Nullable(field_type.clone(), NullableOrigin::JsHost))
            } else {
              field_type.clone()
            });
          }
          match head {
            Calcit::Method(_, calcit::MethodKind::Access) => Some(js_nullish_host_value_type()),
            _ => None,
          }
        }
        Calcit::Method(_, calcit::MethodKind::ExternalSet(_)) => xs.get(2).and_then(|value| resolve_type_value(value, scope_types)),

        // Native JavaScript access/calls remain explicit JsNullish boundary values,
        // not inferred nil joins or nominal Option values. The opaque JsObject payload
        // prevents an unchecked host value from matching strong Calcit types.
        Calcit::Method(field_name, calcit::MethodKind::AccessOptional) => {
          if let Some(receiver) = xs.get(1)
            && let Some(field_type) = infer_struct_field_type(receiver, field_name.as_ref(), scope_types)
          {
            return Some(wrap_optional_type(field_type));
          }
          Some(js_nullish_host_value_type())
        }
        Calcit::Method(_, calcit::MethodKind::InvokeNative | calcit::MethodKind::InvokeNativeOptional) => {
          Some(js_nullish_host_value_type())
        }

        // Nested List call: the head is a function call expression
        // First infer what type the head returns, then if it's a function, get its return type
        Calcit::List(_) => {
          if let Some(head_type) = infer_type_from_expr(head, scope_types) {
            if let Some(fn_type) = head_type.resolve_to_nonoptional_fn() {
              let returned = resolve_generic_return_type_parts(
                &fn_type.generics,
                &fn_type.arg_types,
                fn_type.rest_type.as_ref(),
                &fn_type.return_type,
                xs.iter().skip(1),
                scope_types,
              )
              .or_else(|| {
                (fn_type.generics.is_empty() || !fn_type.return_type.contains_type_var()).then(|| fn_type.return_type.clone())
              })?;
              Some(invocation_return_type(&fn_type, returned, false))
            } else {
              if xs.len() == 2 && matches!(xs.get(1), Some(Calcit::Tag(_))) && head_type.resolve_to_struct().is_some() {
                return None;
              }
              match head_type.as_ref() {
                CalcitTypeAnnotation::DynFn => Some(calcit::DYNAMIC_TYPE.clone()),
                // If head returns a non-function type, the call will fail at runtime
                // Return the non-callable type so caller can detect this issue
                _ => Some(head_type),
              }
            }
          } else {
            None
          }
        }

        Calcit::Tag(field_tag) if xs.len() == 2 => xs
          .get(1)
          .and_then(|target| infer_struct_field_type(target, field_tag.ref_str(), scope_types)),

        _ => None,
      }
    }

    _ => None,
  }
}

fn infer_preprocessed_function_type(xs: &CalcitList) -> Arc<CalcitTypeAnnotation> {
  let is_async = xs.iter().skip(3).any(CalcitTypeAnnotation::hint_form_marks_async);
  let (parameter_types, inferred_rest_type) = infer_preprocessed_function_parameters(xs.get(2));
  let lexical_generics = crate::calcit::type_annotation::lexical_type_variables_in_forms(xs.iter().skip(2));
  let hinted = xs
    .iter()
    .skip(3)
    .find_map(|form| CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form_in_scope(form, &lexical_generics));
  let Some(hinted) = hinted else {
    // Preserve independently inferred output when every lexical input already
    // carries evidence, including call-site parameter contexts. Open inputs
    // remain open; an expected return declaration is never output evidence.
    let Some(inferred) = infer_unhinted_callback_signature(xs, &ScopeTypes::new()) else {
      return Arc::new(CalcitTypeAnnotation::DynFn);
    };
    let CalcitTypeAnnotation::Fn(signature) = inferred.as_ref() else {
      return Arc::new(CalcitTypeAnnotation::DynFn);
    };
    // An unused open input imposes no capability requirement on the caller.
    // Do not discard a known result merely because such a parameter is open.
    // Used open inputs still need contextual or declared evidence.
    let reads_open_parameter = xs.get(2).is_some_and(|params| {
      let Calcit::List(params) = params else { return true };
      params.iter().any(|parameter| {
        let Calcit::Local(parameter) = parameter else { return true };
        super::contains_dynamic_type(&parameter.type_info)
          && xs.iter().skip(3).any(|body| expression_reads_parameter(body, &parameter.sym))
      })
    });
    if signature.rest_type.is_some() || reads_open_parameter {
      return Arc::new(CalcitTypeAnnotation::DynFn);
    }
    return mark_async_callable(inferred, is_async);
  };
  let CalcitTypeAnnotation::Fn(fn_annotation) = hinted.as_ref() else {
    if is_async && let Some(inferred) = infer_unhinted_callback_signature(xs, &ScopeTypes::new()) {
      return mark_async_callable(inferred, true);
    }
    return mark_async_callable(hinted, is_async);
  };

  // Contextual metadata cannot invent lexical parameters. In particular, a
  // zero-argument callback does not become unary because its callee expects
  // a String input. Keep the actual fixed call shape alongside its evidence.
  let mut arg_types = fn_annotation
    .arg_types
    .iter()
    .take(parameter_types.len())
    .cloned()
    .collect::<Vec<_>>();
  for parameter_type in parameter_types.iter().skip(arg_types.len()) {
    arg_types.push(parameter_type.clone());
  }

  let fn_kind = match xs.first() {
    Some(Calcit::Syntax(CalcitSyntax::Defmacro, _)) => SchemaKind::Macro,
    _ => fn_annotation.fn_kind,
  };
  // Legacy `?` is a property of the lexical parameter list, not of a
  // nil-joined value type. Preserve it when a local function gains a signature.
  let runtime_arity = fn_annotation.runtime_arity.or_else(|| {
    let Calcit::List(params) = xs.get(2)? else { return None };
    let shape = super::analyze_def_schema_param_shape(params);
    if shape.optional == 0 || !shape.errors.is_empty() {
      return None;
    }
    let fixed_count = shape.required + shape.optional;
    let optional_count = if shape.has_rest {
      shape.optional
    } else {
      shape.optional.max(calcit::trailing_option_arg_count(&arg_types, fixed_count))
    };
    Some(calcit::ProcArity {
      min: fixed_count - optional_count,
      max: (!shape.has_rest).then_some(fixed_count),
    })
  });

  mark_async_callable(
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: fn_annotation.open_reason,
      cases: fn_annotation.cases.clone(),
      guard: None,
      runtime_arity,
      generics: fn_annotation.generics.clone(),
      where_bounds: fn_annotation.where_bounds.clone(),
      arg_types,
      return_type: fn_annotation.return_type.clone(),
      fn_kind,
      rest_type: fn_annotation.rest_type.clone().or(inferred_rest_type),
      features: fn_annotation.features.clone(),
    }))),
    is_async,
  )
}

/// Conservatively include captures and shadowed names, but not quoted data or metadata.
fn expression_reads_parameter(expr: &Calcit, name: &str) -> bool {
  match expr {
    Calcit::Local(local) => local.sym.as_ref() == name,
    Calcit::Fn { .. } => true,
    Calcit::List(items) => {
      if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote | CalcitSyntax::HintFn, _))) {
        return false;
      }
      items.iter().any(|item| expression_reads_parameter(item, name))
    }
    _ => false,
  }
}

/// Recover a concrete signature from an already preprocessed anonymous
/// callback when its body has a statically known final expression. Callers
/// choose whether using the recovered signature is appropriate for their
/// contract; ordinary unhinted functions remain dynamic by default.
pub(crate) fn infer_unhinted_callback_signature(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let fn_kind = match xs.first()? {
    Calcit::Syntax(CalcitSyntax::Defmacro, _) => SchemaKind::Macro,
    Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport, _) => SchemaKind::Fn,
    _ => return None,
  };
  if xs.len() <= 3
    || xs.iter().skip(3).any(|form| {
      matches!(
        CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(form).as_deref(),
        Some(CalcitTypeAnnotation::Fn(_))
      )
    })
  {
    return None;
  }
  if let Some(Calcit::List(params)) = xs.get(2)
    && params
      .iter()
      .any(|param| matches!(param, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  {
    // Function annotations do not retain rest-parameter call shapes.
    // Recovering these callbacks as fixed arity would reject variadic lambdas.
    return None;
  }
  let (arg_types, rest_type) = infer_preprocessed_function_parameters(xs.get(2));
  let return_type = infer_type_from_expr(xs.get(xs.len() - 1)?, scope_types)
    .filter(|annotation| !matches!(annotation.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn))?;
  Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    arg_types,
    return_type,
    fn_kind,
    rest_type,
    features: Arc::new(std::collections::HashSet::new()),
  }))))
}

fn infer_preprocessed_function_parameters(
  params: Option<&Calcit>,
) -> (Vec<Arc<CalcitTypeAnnotation>>, Option<Arc<CalcitTypeAnnotation>>) {
  let Some(Calcit::List(params)) = params else {
    return (vec![], None);
  };

  let mut fixed = vec![];
  let mut expects_rest_binding = false;
  let mut rest_type = None;
  for param in params.iter() {
    match param {
      Calcit::Syntax(CalcitSyntax::ArgSpread, _) => expects_rest_binding = true,
      Calcit::Local(local) if expects_rest_binding => {
        rest_type = Some(match local.type_info.as_ref() {
          CalcitTypeAnnotation::Variadic(inner) => inner.clone(),
          CalcitTypeAnnotation::Dynamic => calcit::DYNAMIC_TYPE.clone(),
          other => Arc::new(other.to_owned()),
        });
        expects_rest_binding = false;
      }
      Calcit::Local(local) => fixed.push(local.type_info.clone()),
      _ => {}
    }
  }
  if expects_rest_binding && rest_type.is_none() {
    rest_type = Some(calcit::DYNAMIC_TYPE.clone());
  }
  (fixed, rest_type)
}

fn resolve_impl_origin(value: &Calcit, scope_types: &ScopeTypes) -> Option<(EdnTag, Option<Arc<CalcitTrait>>)> {
  let resolved_trait = match value {
    Calcit::Trait(trait_def) => Some(trait_def.to_owned()),
    Calcit::Import(import) => match resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
      Some(Calcit::Trait(trait_def)) => Some(Arc::new(trait_def.as_ref().clone().with_definition_ref(&import.ns, &import.def))),
      _ => lookup_source_backed_trait_def(&import.ns, &import.def)
        .map(|trait_def| Arc::new(trait_def.with_definition_ref(&import.ns, &import.def))),
    },
    Calcit::Symbol { sym, info, .. } => {
      if let Some(local_type) = scope_types.get(sym) {
        let resolved = resolve_trait_type_ref(local_type.clone());
        return resolved
          .as_trait_definition()
          .cloned()
          .map(|trait_def| (trait_def.name.clone(), Some(Arc::new(trait_def))));
      }
      match resolve_program_value_for_preprocess(&info.at_ns, sym, None) {
        Some(Calcit::Trait(trait_def)) => Some(trait_def),
        _ => super::resolve_trait_reference_target(value, &info.at_ns).and_then(|(ns, def)| {
          lookup_source_backed_trait_def(&ns, &def).map(|trait_def| Arc::new(trait_def.with_definition_ref(&ns, &def)))
        }),
      }
    }
    Calcit::Local(_) => resolve_type_value(value, scope_types)
      .and_then(|annotation| annotation.as_trait_definition().cloned())
      .map(Arc::new),
    _ => None,
  };
  if let Some(trait_def) = resolved_trait {
    return Some((trait_def.name.to_owned(), Some(trait_def)));
  }

  match value {
    Calcit::Tag(name) => Some((name.to_owned(), None)),
    Calcit::Str(name) | Calcit::Symbol { sym: name, .. } => Some((EdnTag(name.to_owned()), None)),
    _ => None,
  }
}

fn is_enum_constructor(value: &Calcit) -> bool {
  matches!(value, Calcit::Proc(CalcitProc::NativeEnum))
    || matches!(value, Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "::")
    || matches!(value, Calcit::Symbol { sym, .. } if sym.as_ref() == "::")
}

fn is_list_constructor(value: &Calcit) -> bool {
  matches!(value, Calcit::Proc(CalcitProc::List))
    || matches!(value, Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "[]")
    || matches!(value, Calcit::Symbol { sym, .. } if sym.as_ref() == "[]")
}

fn extract_impl_pair(value: &Calcit) -> Option<(&Calcit, &Calcit)> {
  match value {
    Calcit::Enum(enum_value) if enum_value.extra.len() == 1 => Some((enum_value.tag.as_ref(), enum_value.extra.first()?)),
    Calcit::List(items) if items.len() == 2 => Some((items.first()?, items.get(1)?)),
    Calcit::List(items)
      if items.len() == 3
        && items
          .first()
          .is_some_and(|head| is_enum_constructor(head) || is_list_constructor(head)) =>
    {
      Some((items.get(1)?, items.get(2)?))
    }
    _ => None,
  }
}

fn extract_impl_field_name(value: &Calcit) -> Option<EdnTag> {
  match value {
    Calcit::Method(name, _) | Calcit::Str(name) | Calcit::Symbol { sym: name, .. } => Some(EdnTag(name.to_owned())),
    Calcit::Tag(name) => Some(name.to_owned()),
    _ => None,
  }
}

fn normalize_static_metadata_form(value: &Calcit) -> Calcit {
  match value {
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) && items.len() == 2 => {
      normalize_static_metadata_form(items.get(1).expect("quoted metadata value"))
    }
    Calcit::List(items) => {
      let skip_head = items.first().is_some_and(|head| {
        matches!(head, Calcit::Proc(CalcitProc::List))
          || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "[]")
          || matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == "[]")
      });
      let normalized = items
        .iter()
        .skip(usize::from(skip_head))
        .map(normalize_static_metadata_form)
        .collect::<Vec<_>>();
      Calcit::List(Arc::new(CalcitList::from(normalized.as_slice())))
    }
    _ => value.to_owned(),
  }
}

/// Check quoted method metadata without evaluating computed declarations.
pub(crate) fn check_trait_method_signatures(args: &CalcitList) -> Option<(String, &Calcit)> {
  let Calcit::List(methods) = args.get(1)? else {
    return None;
  };
  if !methods.first().is_some_and(is_list_constructor) {
    return None;
  }
  for entry in methods.iter().skip(1) {
    let Some((name, type_form)) = extract_impl_pair(entry) else {
      continue;
    };
    let Calcit::List(quoted) = type_form else {
      continue;
    };
    if quoted.len() != 2 || !matches!(quoted.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) {
      continue;
    }
    let Some(name) = extract_impl_field_name(name) else {
      continue;
    };
    if let Err(error) = builtins::meta::parse_trait_method_signature(name.ref_str(), quoted.get(1)?) {
      return Some((error.msg, type_form));
    }
  }
  None
}

fn resolve_trait_parent_for_preprocess(item: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTrait>> {
  match item {
    Calcit::Trait(trait_def) => Some(trait_def.to_owned()),
    Calcit::Import(import) => match resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
      Some(Calcit::Trait(trait_def)) => {
        if trait_def.definition_ref.is_some() {
          Some(trait_def)
        } else {
          Some(Arc::new(trait_def.as_ref().clone().with_definition_ref(&import.ns, &import.def)))
        }
      }
      _ => lookup_source_backed_trait_def(&import.ns, &import.def)
        .map(|trait_def| Arc::new(trait_def.with_definition_ref(&import.ns, &import.def))),
    },
    Calcit::Local(_) => resolve_type_value(item, scope_types)
      .and_then(|annotation| annotation.as_trait_definition().cloned())
      .map(Arc::new),
    _ => None,
  }
}

fn same_static_trait_origin(left: &CalcitTrait, right: &CalcitTrait) -> bool {
  if left.has_same_origin(right) {
    return true;
  }
  // Source-backed traits (`runtime_id: None`) and evaluated top-level traits
  // (`runtime_id: Some(..)`) share their qualified `definition_ref`, whereas two
  // distinct runtime traits never collapse by name.
  if left.runtime_id.is_some() != right.runtime_id.is_some() && left.definition_ref.is_some() && right.definition_ref.is_some() {
    return left.definition_ref == right.definition_ref;
  }
  false
}

fn infer_trait_value(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<CalcitTrait> {
  use std::hash::{Hash, Hasher};

  let mut args = xs.iter().skip(1).map(normalize_static_metadata_form).collect::<Vec<_>>();
  // Parents are evaluated trait values at runtime; statically, resolve each
  // imported or local reference to its trait definition.
  if let Some(Calcit::List(parents)) = xs.get(3) {
    let resolved = parents
      .iter()
      .filter(|item| !is_list_constructor(item))
      .map(|item| resolve_trait_parent_for_preprocess(item, scope_types).map(Calcit::Trait))
      .collect::<Option<Vec<_>>>()?;
    args[2] = Calcit::from(CalcitList::from(resolved.as_slice()));
  }
  match builtins::meta::trait_new(&args).ok()? {
    Calcit::Trait(trait_def) => {
      let mut inferred = trait_def.as_ref().clone();
      // Derive a deterministic per-form `runtime_id` when a non-core source
      // location is present so repeated inference passes over the same local
      // `&trait::new` form agree while distinct local forms `ta` and `tb`
      // never share an origin.
      if let Some(loc) = xs.iter().find_map(|item| {
        super::find_calcit_location_matching(item, |loc| {
          !calcit::is_bundled_core_ns(&loc.ns) && loc.def.as_ref() != super::GENERATED_DEF
        })
      }) {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        loc.ns.hash(&mut hasher);
        loc.def.hash(&mut hasher);
        loc.coord.hash(&mut hasher);
        inferred.runtime_id = Some(hasher.finish() | (1u64 << 63));
      }
      Some(inferred)
    }
    _ => None,
  }
}

/// Static declaration check for `&trait::new name members parents`: every
/// parent resolves to a trait of the same kind (external-object or ordinary),
/// the reachable set has no cycle and member names stay unique.
pub(crate) fn check_trait_requires_declaration(
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
) -> Option<String> {
  let Some(Calcit::List(parents)) = args.get(2) else {
    return None;
  };
  let mut resolved = vec![];
  for parent in parents.iter().filter(|item| !is_list_constructor(item)) {
    match resolve_trait_parent_for_preprocess(parent, scope_types) {
      Some(trait_def) => resolved.push(trait_def),
      None => {
        return Some(format!(
          "trait {file_ns}/{def_name} requires `{parent}`, which is not a trait definition"
        ));
      }
    }
  }
  let arg_trait_name = match args.first() {
    Some(Calcit::Tag(tag)) => Some(tag.ref_str()),
    Some(Calcit::Symbol { sym, .. } | Calcit::Str(sym)) => Some(sym.as_ref()),
    _ => None,
  };
  // Source resolution also covers external-object field members, which the
  // runtime constructor does not evaluate outside JS; local `deftrait` forms
  // inside functions fall back to their normalized `&trait::new` arguments.
  let mut child = match lookup_source_backed_trait_def(file_ns, def_name)
    .filter(|source_child| arg_trait_name.is_none_or(|name| source_child.name.ref_str() == name))
  {
    Some(source_child) => {
      let mut child = source_child.with_definition_ref(file_ns, def_name);
      child.runtime_id = None;
      child
    }
    None => {
      let normalized = args.iter().take(2).map(normalize_static_metadata_form).collect::<Vec<_>>();
      let Ok(Calcit::Trait(local_child)) = builtins::meta::trait_new(&normalized) else {
        return None;
      };
      let mut child = local_child.as_ref().clone();
      child.definition_ref = None;
      child
    }
  };
  let child_external = trait_is_external_object(&child);
  for parent in resolved.iter() {
    if trait_is_external_object(parent) != child_external {
      let kind = |external: bool| {
        if external {
          "an external-object trait"
        } else {
          "an ordinary trait"
        }
      };
      return Some(format!(
        "trait {file_ns}/{def_name} is {} but requires {}, which is {}",
        kind(child_external),
        parent.origin_label(),
        kind(!child_external)
      ));
    }
  }
  child.requires = std::sync::Arc::new(vec![]);
  child.with_requires(resolved).err()
}

fn is_core_fn_head(head: &Calcit, name: &str) -> bool {
  matches!(
    head,
    Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == name
  ) || matches!(
    head,
    Calcit::Fn { info, .. } if info.def_ns.as_ref() == calcit::CORE_NS && info.name.as_ref() == name
  )
}

fn is_impl_traits_call_head(head: &Calcit) -> bool {
  matches!(
    head,
    Calcit::Proc(CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits)
  )
}

pub(super) fn nominal_def_ref_of(annotation: &CalcitTypeAnnotation) -> Option<String> {
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&Arc::new(annotation.clone()));
  match expanded.as_ref() {
    CalcitTypeAnnotation::StructDef(def) => def.definition_ref.as_deref().map(str::to_owned),
    CalcitTypeAnnotation::EnumDef(def) => def.definition_ref().map(|r| r.as_ref().to_owned()),
    CalcitTypeAnnotation::Struct(def, _) => def.definition_ref.as_deref().map(str::to_owned),
    CalcitTypeAnnotation::Enum(def, _) => def.definition_ref().map(|r| r.as_ref().to_owned()),
    CalcitTypeAnnotation::TypeRef(_, _) => {
      if let Some((def, path)) = expanded.resolve_to_struct_with_ref() {
        def
          .definition_ref
          .as_deref()
          .map(str::to_owned)
          .or_else(|| path.map(|(ns, def)| format!("{ns}/{def}")))
      } else if let Some((def, path)) = expanded.resolve_to_enum_with_ref() {
        def
          .definition_ref()
          .map(|r| r.as_ref().to_owned())
          .or_else(|| path.map(|(ns, def)| format!("{ns}/{def}")))
      } else {
        None
      }
    }
    _ => None,
  }
}

pub(crate) fn is_statically_coherent_nominal_type(annotation: &CalcitTypeAnnotation) -> bool {
  nominal_def_ref_of(annotation).is_some()
}

fn is_statically_coherent_nominal_ready(annotation: &CalcitTypeAnnotation) -> bool {
  let Some(def_ref) = nominal_def_ref_of(annotation) else {
    return false;
  };
  if let Some((ns, def)) = def_ref.rsplit_once('/')
    && definition_has_pending_impl_compilation(ns, def)
  {
    return false;
  }
  true
}

/// Resolve an expression's static type alongside whether its static impl table
/// is known to contain every runtime trait impl. Nested `CoreLet`, `If`,
/// `impl-traits`, and struct field-update expressions traverse their inputs in a
/// single linear pass.
pub(crate) fn resolve_type_and_impl_completeness(expr: &Calcit, scope_types: &ScopeTypes) -> (Option<Arc<CalcitTypeAnnotation>>, bool) {
  match expr {
    Calcit::Struct(_) | Calcit::Enum(_) | Calcit::StructDef(_) | Calcit::EnumDef(_) => (resolve_type_value(expr, scope_types), true),
    Calcit::Local(local) => {
      let ty = resolve_type_value(expr, scope_types);
      let complete = ty.as_deref().is_some_and(|resolved| {
        !scope_types.has_incomplete_impls(&local.sym)
          && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
      });
      (ty, complete)
    }
    Calcit::Symbol { sym, info, .. } => {
      if scope_types.contains_key(sym) {
        let ty = resolve_type_value(expr, scope_types);
        let complete = ty.as_deref().is_some_and(|resolved| {
          !scope_types.has_incomplete_impls(sym)
            && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
        });
        (ty, complete)
      } else {
        resolve_named_nominal_completeness(&info.at_ns, sym, None, expr, scope_types)
      }
    }
    Calcit::Import(CalcitImport { ns, def, def_id, .. }) => resolve_named_nominal_completeness(ns, def, *def_id, expr, scope_types),
    Calcit::List(items) => {
      let Some(head) = items.first() else {
        return (resolve_type_value(expr, scope_types), false);
      };
      if matches!(head, Calcit::Syntax(CalcitSyntax::CoreLet, _)) && items.len() >= 3 {
        let inner_scope = core_let_scope(items, scope_types);
        let tail = &items[items.len() - 1];
        let (ty, tail_complete) = resolve_type_and_impl_completeness(tail, &inner_scope);
        let complete = ty.as_deref().is_some_and(|resolved| {
          tail_complete && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
        });
        return (ty, complete);
      }
      if is_core_fn_head(head, "do") && items.len() >= 2 {
        let tail = &items[items.len() - 1];
        let (ty, tail_complete) = resolve_type_and_impl_completeness(tail, scope_types);
        let complete = ty.as_deref().is_some_and(|resolved| {
          tail_complete && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
        });
        return (ty, complete);
      }
      if matches!(head, Calcit::Syntax(CalcitSyntax::If, _)) {
        return infer_if_branches(items, scope_types, true);
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeStructNew)) {
        let ty = resolve_type_value(expr, scope_types);
        let complete = matches!(ty.as_deref(), Some(CalcitTypeAnnotation::StructDef(_)));
        return (ty, complete);
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeEnumNew)) {
        let ty = resolve_type_value(expr, scope_types);
        let complete = matches!(ty.as_deref(), Some(CalcitTypeAnnotation::EnumDef(_)));
        return (ty, complete);
      }
      if is_impl_traits_call_head(head) {
        let Some(inner_base) = items.get(1) else {
          return (resolve_type_value(expr, scope_types), false);
        };
        let (Some(base), inner_complete) = resolve_type_and_impl_completeness(inner_base, scope_types) else {
          return (None, false);
        };
        let impl_values = items
          .iter()
          .skip(2)
          .map(|value| resolve_impl_annotation(value, scope_types))
          .collect::<Option<Vec<_>>>();
        if let Some(impl_values) = impl_values
          && let Some(attached) = attach_impls_to_type(base.as_ref(), inner_base, impl_values)
        {
          let ty = if matches!(
            head,
            Calcit::Proc(CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits)
          ) {
            Some(attached)
          } else {
            resolve_type_value(expr, scope_types)
          };
          let complete = inner_complete
            && ty
              .as_deref()
              .is_some_and(|resolved| !matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)));
          return (ty, complete);
        }
        return (resolve_type_value(expr, scope_types), false);
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeStruct)) {
        let Some(proto) = items.get(1) else {
          return (proc_signature_return_type(&CalcitProc::NativeStruct), false);
        };
        let (struct_value, proto_complete) = resolve_struct_value_inner(proto, scope_types, true);
        let Some(struct_value) = struct_value else {
          return (proc_signature_return_type(&CalcitProc::NativeStruct), false);
        };
        let inferred = infer_struct_value_literal_type_with_proto(items, struct_value, scope_types);
        let complete = inferred.is_some() && proto_complete;
        let ty = inferred.or_else(|| proc_signature_return_type(&CalcitProc::NativeStruct));
        return (ty, complete);
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeStructFromMap)) {
        let Some(proto) = items.get(1) else {
          return (proc_signature_return_type(&CalcitProc::NativeStructFromMap), false);
        };
        let (struct_value, proto_complete) = resolve_struct_value_inner(proto, scope_types, true);
        let Some(struct_value) = struct_value else {
          return (proc_signature_return_type(&CalcitProc::NativeStructFromMap), false);
        };
        return (
          Some(Arc::new(CalcitTypeAnnotation::struct_type(struct_value.struct_ref))),
          proto_complete,
        );
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeNamedEnumNew)) || is_core_fn_head(head, "%::") {
        let Some(proto) = items.get(1) else {
          return (proc_signature_return_type(&CalcitProc::NativeNamedEnumNew), false);
        };
        let (enum_proto, proto_complete) = resolve_enum_value_inner(proto, scope_types, true);
        let Some(enum_proto) = enum_proto else {
          return (proc_signature_return_type(&CalcitProc::NativeNamedEnumNew), false);
        };
        let inferred = infer_enum_annotation_with_proto(items, enum_proto, scope_types);
        let complete = inferred.as_deref().is_some_and(|resolved| {
          proto_complete && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
        });
        let ty = inferred.or_else(|| proc_signature_return_type(&CalcitProc::NativeNamedEnumNew));
        return (ty, complete);
      }
      if matches!(
        head,
        Calcit::Proc(
          CalcitProc::NativeStructAssoc
            | CalcitProc::NativeStructAssocAt
            | CalcitProc::NativeStructWith
            | CalcitProc::NativeStructWithAt
        )
      ) || is_core_fn_head(head, "update")
      {
        if let Some(receiver) = items.get(1) {
          let (recv_ty, recv_complete) = resolve_type_and_impl_completeness(receiver, scope_types);
          if let Some(record_type) = recv_ty
            && record_type.resolve_to_struct().is_some()
          {
            let ty = if is_core_fn_head(head, "update") && matches!(head, Calcit::Fn { .. }) {
              resolve_type_value(expr, scope_types)
            } else {
              Some(record_type)
            };
            let complete = ty.as_deref().is_some_and(|resolved| {
              recv_complete
                && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
            });
            return (ty, complete);
          }
        }
        return (resolve_type_value(expr, scope_types), false);
      }
      let ty = resolve_type_value(expr, scope_types);
      let complete = ty.as_deref().is_some_and(is_statically_coherent_nominal_ready);
      (ty, complete)
    }
    _ => {
      let ty = resolve_type_value(expr, scope_types);
      let complete = ty.as_deref().is_some_and(is_statically_coherent_nominal_ready);
      (ty, complete)
    }
  }
}

fn proc_signature_return_type(proc: &CalcitProc) -> Option<Arc<CalcitTypeAnnotation>> {
  proc.get_type_signature().map(|sig| sig.return_type.clone())
}

fn definition_has_pending_impl_compilation(ns: &str, def: &str) -> bool {
  if program::lookup_runtime_ready(ns, def).is_some() {
    return false;
  }
  super::PREPROCESS_COMPILE_GUARD.with(|guard| {
    let guard = guard.borrow();
    if guard
      .iter()
      .any(|(namespace, definition)| namespace.as_ref() == ns && definition.as_ref() == def)
    {
      return true;
    }
    let pending = guard
      .iter()
      .filter_map(|(namespace, definition)| program::lookup_def_id(namespace, definition))
      .collect::<HashSet<_>>();
    !pending.is_empty() && program::compiled_initializer_has_pending_dependency(ns, def, &pending)
  })
}

fn resolve_named_nominal_completeness(
  ns: &str,
  def: &str,
  def_id: Option<u32>,
  expr: &Calcit,
  scope_types: &ScopeTypes,
) -> (Option<Arc<CalcitTypeAnnotation>>, bool) {
  let ty = resolve_type_value(expr, scope_types);
  let is_nominal_def = ty
    .as_deref()
    .is_some_and(|resolved| matches!(resolved, CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::EnumDef(_)))
    || program::lookup_def_code(ns, def)
      .as_ref()
      .is_some_and(code_resolves_to_nominal_type_def);
  if !is_nominal_def {
    return (ty, false);
  }
  if program::lookup_runtime_ready(ns, def).is_some() {
    return (ty, true);
  }
  if definition_has_pending_impl_compilation(ns, def) {
    return (ty, false);
  }
  if !program::has_def_code(ns, def) {
    return (ty, true);
  }
  match resolve_program_value_for_preprocess(ns, def, def_id) {
    Some(Calcit::StructDef(struct_def)) => (Some(Arc::new(CalcitTypeAnnotation::StructDef(struct_def))), true),
    Some(Calcit::EnumDef(enum_def)) => (Some(Arc::new(CalcitTypeAnnotation::EnumDef(enum_def))), true),
    Some(Calcit::Struct(struct_value)) => (Some(Arc::new(CalcitTypeAnnotation::struct_type(struct_value.struct_ref))), true),
    Some(_) => (ty, !definition_has_pending_impl_compilation(ns, def)),
    None => (ty, false),
  }
}

/// Whether `expr` denotes a value whose static impl table is known to contain
/// every trait impl present at runtime. Parameters, pattern bindings, `TypeRef`
/// values, opaque calls, and nested `impl-traits` calls built on incomplete bases
/// may already carry extra runtime impls, so missing required parent checks are
/// deferred to runtime while duplicate checks remain active.
pub(crate) fn expr_has_complete_impls(expr: &Calcit, resolved: &CalcitTypeAnnotation, scope_types: &ScopeTypes) -> bool {
  match expr {
    Calcit::Import(CalcitImport { ns, def, .. }) if definition_has_pending_impl_compilation(ns, def) => {
      return false;
    }
    Calcit::Symbol { sym, info, .. } if !scope_types.contains_key(sym) && definition_has_pending_impl_compilation(&info.at_ns, sym) => {
      return false;
    }
    _ => {}
  }
  match expr {
    Calcit::Struct(_) | Calcit::Enum(_) | Calcit::StructDef(_) | Calcit::EnumDef(_) => true,
    Calcit::Local(local) => {
      !scope_types.has_incomplete_impls(&local.sym)
        && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
    }
    Calcit::Symbol { sym, info, .. } => {
      if scope_types.contains_key(sym) {
        !scope_types.has_incomplete_impls(sym)
          && (!matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(resolved))
      } else {
        resolve_named_nominal_completeness(&info.at_ns, sym, None, expr, scope_types).1
      }
    }
    Calcit::Import(CalcitImport { ns, def, def_id, .. }) => resolve_named_nominal_completeness(ns, def, *def_id, expr, scope_types).1,
    Calcit::List(items) => {
      let Some(head) = items.first() else {
        return false;
      };
      if matches!(head, Calcit::Proc(CalcitProc::NativeStructNew)) {
        return matches!(resolved, CalcitTypeAnnotation::StructDef(_));
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeEnumNew)) {
        return matches!(resolved, CalcitTypeAnnotation::EnumDef(_));
      }
      if is_impl_traits_call_head(head) {
        return items
          .get(1)
          .is_some_and(|inner_base| resolve_type_and_impl_completeness(inner_base, scope_types).1)
          && items.iter().skip(2).all(|arg| resolve_impl_annotation(arg, scope_types).is_some());
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeStruct | CalcitProc::NativeStructFromMap)) {
        return items
          .get(1)
          .is_some_and(|proto| resolve_struct_value_inner(proto, scope_types, true).1);
      }
      if matches!(head, Calcit::Proc(CalcitProc::NativeNamedEnumNew)) || is_core_fn_head(head, "%::") {
        return items
          .get(1)
          .is_some_and(|proto| resolve_enum_value_inner(proto, scope_types, true).1);
      }
      if matches!(
        head,
        Calcit::Proc(
          CalcitProc::NativeStructAssoc
            | CalcitProc::NativeStructAssocAt
            | CalcitProc::NativeStructWith
            | CalcitProc::NativeStructWithAt
        )
      ) || is_core_fn_head(head, "update")
      {
        if matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) && !is_statically_coherent_nominal_ready(resolved) {
          return false;
        }
        return items.get(1).is_some_and(|receiver| {
          let (recv_ty, recv_complete) = resolve_type_and_impl_completeness(receiver, scope_types);
          recv_complete && recv_ty.is_some_and(|ty| ty.resolve_to_struct().is_some())
        });
      }
      if matches!(head, Calcit::Syntax(CalcitSyntax::CoreLet, _)) && items.len() >= 3 {
        if matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) && !is_statically_coherent_nominal_ready(resolved) {
          return false;
        }
        return resolve_type_and_impl_completeness(expr, scope_types).1;
      }
      if is_core_fn_head(head, "do") && items.len() >= 2 {
        if matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) && !is_statically_coherent_nominal_ready(resolved) {
          return false;
        }
        return items
          .iter()
          .last()
          .is_some_and(|tail| resolve_type_and_impl_completeness(tail, scope_types).1);
      }
      if matches!(head, Calcit::Syntax(CalcitSyntax::If, _)) && items.len() == 4 {
        // A joined `TypeRef` may carry runtime impls its declaration table lacks unless it is statically coherent.
        if matches!(resolved, CalcitTypeAnnotation::TypeRef(_, _)) && !is_statically_coherent_nominal_ready(resolved) {
          return false;
        }
        return infer_if_branches(items, scope_types, true).1;
      }
      is_statically_coherent_nominal_ready(resolved)
    }
    _ => is_statically_coherent_nominal_ready(resolved),
  }
}

/// Static coherence check for `impl-traits`: reject duplicate implementations of
/// one nominal trait origin on the same type, and require impls of all traits
/// each attached origin declares in `requires`.
pub(crate) fn check_impl_attachment_coherence(args: &CalcitList, scope_types: &ScopeTypes) -> Option<(&'static str, String)> {
  let base_expr = args.first()?;
  let (Some(base), resolved_complete) = resolve_type_and_impl_completeness(base_expr, scope_types) else {
    return None;
  };
  let base_impls_complete = resolved_complete
    && (!matches!(base.as_ref(), CalcitTypeAnnotation::TypeRef(_, _)) || is_statically_coherent_nominal_ready(base.as_ref()));
  let mut impls: Vec<Arc<CalcitImpl>> = match base.as_ref() {
    CalcitTypeAnnotation::StructDef(definition) | CalcitTypeAnnotation::Struct(definition, _) => definition.impls.to_vec(),
    CalcitTypeAnnotation::EnumDef(definition) | CalcitTypeAnnotation::Enum(definition, _) => definition.impls().to_vec(),
    CalcitTypeAnnotation::TypeRef(name, _) => {
      let reference = name.trim_start_matches('\'').trim_start_matches(':');
      if let Some((ns, def)) = reference.rsplit_once('/')
        && let Some(resolved) = resolve_program_value_for_preprocess(ns, def, None)
      {
        match resolved {
          Calcit::StructDef(definition) => definition.impls.to_vec(),
          Calcit::EnumDef(definition) => definition.impls().to_vec(),
          _ => base
            .resolve_to_struct()
            .map(|definition| definition.impls)
            .or_else(|| base.resolve_to_enum().map(|definition| definition.impls().to_vec()))?,
        }
      } else {
        base
          .resolve_to_struct()
          .map(|definition| definition.impls)
          .or_else(|| base.resolve_to_enum().map(|definition| definition.impls().to_vec()))?
      }
    }
    _ => return None,
  };
  let mut all_resolved = true;
  for value in args.iter().skip(1) {
    match resolve_impl_annotation(value, scope_types) {
      Some(imp) => impls.push(imp),
      None => all_resolved = false,
    }
  }
  for (idx, imp) in impls.iter().enumerate() {
    let Some(origin) = imp.origin() else { continue };
    if impls[..idx].iter().any(|earlier| {
      earlier
        .origin()
        .is_some_and(|earlier_origin| same_static_trait_origin(earlier_origin, origin))
    }) {
      return Some((
        "E_DUPLICATE_TRAIT_IMPL",
        format!(
          "duplicate implementation of trait {} on the same type; a type has at most one implementation per nominal trait origin",
          origin.origin_label()
        ),
      ));
    }
  }
  if !all_resolved || !base_impls_complete {
    return None;
  }
  for imp in impls.iter() {
    let Some(origin) = imp.origin() else { continue };
    let Ok(reachable) = origin.normalized_reachable_traits() else {
      continue;
    };
    for required in reachable.iter().filter(|required| !same_static_trait_origin(required, origin)) {
      let attached = impls.iter().any(|candidate| {
        candidate
          .origin()
          .is_some_and(|candidate_origin| same_static_trait_origin(candidate_origin, required))
      });
      if !attached {
        return Some((
          "E_IMPL_MISSING_REQUIRED_TRAIT",
          format!(
            "an impl of trait {} requires an impl of trait {} on the same type; attach one before or with it",
            origin.origin_label(),
            required.origin_label()
          ),
        ));
      }
    }
  }
  None
}

fn extract_impl_associated_types(form: &Calcit) -> Option<Vec<crate::calcit::CalcitAssociatedTypeBinding>> {
  let Calcit::List(bindings_list) = form else {
    return None;
  };
  let start = usize::from(bindings_list.first().is_some_and(is_list_constructor));
  let mut out = Vec::new();
  for binding in bindings_list.iter().skip(start) {
    let Calcit::List(pair) = binding else { return None };
    let offset = usize::from(pair.first().is_some_and(is_list_constructor));
    let (Some(raw_name), Some(raw_type)) = (pair.get(offset), pair.get(offset + 1)) else {
      return None;
    };
    let (assoc_name, assoc_params) = if let Calcit::List(header) = raw_name {
      let header_offset = usize::from(header.first().is_some_and(is_list_constructor));
      let head_name = extract_impl_field_name(header.get(header_offset)?)?;
      let mut params = Vec::new();
      for p in header.iter().skip(header_offset + 1) {
        let unwrapped = normalize_static_metadata_form(p);
        let param_tag = extract_impl_field_name(&unwrapped)?;
        params.push(Arc::from(param_tag.ref_str()));
      }
      (head_name, params)
    } else {
      (extract_impl_field_name(raw_name)?, vec![])
    };
    let normalized_type = normalize_static_metadata_form(raw_type);
    let assoc_ty = crate::builtins::structs::parse_impl_associated_type_form(&normalized_type, &[]);
    out.push(crate::calcit::CalcitAssociatedTypeBinding::generic(
      assoc_name,
      assoc_params,
      assoc_ty,
    ));
  }
  Some(out)
}

/// Static declaration check for `&impl::new origin entries...`: verify that
/// associated type bindings match those declared on the origin trait.
pub(crate) fn check_impl_associated_types_declaration(args: &CalcitList, scope_types: &ScopeTypes) -> Option<(&'static str, String)> {
  let (_, origin) = resolve_impl_origin(args.first()?, scope_types)?;
  let trait_def = origin?;
  let mut associated_types = Vec::new();
  for item in args.iter().skip(1) {
    let Some((field, value)) = extract_impl_pair(item) else {
      continue;
    };
    let Some(field_name) = extract_impl_field_name(field) else {
      continue;
    };
    if field_name.ref_str() == "&associated-types"
      && let Some(parsed) = extract_impl_associated_types(value)
    {
      associated_types.extend(parsed);
    }
  }
  match crate::builtins::structs::validate_trait_impl_associated_types(&trait_def, &associated_types) {
    Ok(()) => None,
    Err(err) => {
      let code = match err.code() {
        Some("E_TRAIT_ASSOC_TYPE_MISSING") => "E_TRAIT_ASSOC_TYPE_MISSING",
        _ => "E_TRAIT_ASSOC_TYPE_UNKNOWN",
      };
      Some((code, err.msg))
    }
  }
}

/// Static declaration check for `&trait::new`: verify every `Self::Assoc` projection
/// in method signatures refers to an associated type declared on the trait or a parent.
pub(crate) fn check_trait_associated_types_declaration(
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
) -> Option<String> {
  let arg_trait_name = match args.first() {
    Some(Calcit::Tag(tag)) => Some(tag.ref_str()),
    Some(Calcit::Symbol { sym, .. } | Calcit::Str(sym)) => Some(sym.as_ref()),
    _ => None,
  };
  let mut trait_def = match lookup_source_backed_trait_def(file_ns, def_name)
    .filter(|source_child| arg_trait_name.is_none_or(|name| source_child.name.ref_str() == name))
  {
    Some(source_child) => source_child.with_definition_ref(file_ns, def_name),
    None => {
      let mut list_items = vec![Calcit::Proc(CalcitProc::NativeTraitNew)];
      list_items.extend(args.iter().cloned());
      infer_trait_value(&CalcitList::from(list_items.as_slice()), scope_types)?
    }
  };
  if let Some(Calcit::List(parents)) = args.get(2) {
    let resolved: Vec<Arc<CalcitTrait>> = parents
      .iter()
      .filter(|item| !is_list_constructor(item))
      .filter_map(|item| resolve_trait_parent_for_preprocess(item, scope_types))
      .collect();
    if !resolved.is_empty() {
      trait_def.requires = Arc::new(resolved);
    }
  }
  builtins::meta::validate_trait_self_assoc_projections(&trait_def)
    .err()
    .map(|err| err.msg)
}

/// Synthesize the concrete metadata type produced by `&impl::new` without
/// executing method bodies. This lets local impl bindings participate in
/// subsequent `impl-traits` inference just like top-level `defimpl` values.
fn infer_impl_value(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<CalcitImpl> {
  let (name, origin) = resolve_impl_origin(xs.get(1)?, scope_types)?;
  let mut entries = Vec::with_capacity(xs.len().saturating_sub(2));
  let mut associated_types = Vec::new();
  for item in xs.iter().skip(2) {
    let (field, method) = extract_impl_pair(item)?;
    let field_name = extract_impl_field_name(field)?;
    if field_name.ref_str() == "&associated-types" {
      associated_types.extend(extract_impl_associated_types(method)?);
      continue;
    }
    entries.push((field_name, method.to_owned()));
  }
  entries.sort_by(|a, b| a.0.ref_str().cmp(b.0.ref_str()));
  if entries.windows(2).any(|pair| pair[0].0 == pair[1].0) {
    return None;
  }
  let fields = entries.iter().map(|(field, _)| field.to_owned()).collect();
  let values = entries.into_iter().map(|(_, method)| method).collect();
  Some(CalcitImpl {
    name,
    origin,
    fields: Arc::new(fields),
    values: Arc::new(values),
    associated_types: Arc::new(associated_types),
  })
}

fn resolve_impl_annotation(value: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitImpl>> {
  let inferred = resolve_type_value(value, scope_types)?;
  match inferred.as_ref() {
    CalcitTypeAnnotation::Custom(inner) => match inner.as_ref() {
      Calcit::Impl(impl_def) => Some(impl_def.to_owned()),
      _ => None,
    },
    _ => None,
  }
}

/// Preserve the nominal data type of `impl-traits` while merging every impl
/// whose metadata is statically known. If any attachment is opaque, return
/// `None` so the builtin signature provides a conservative open type instead
/// of a nominal type with an incorrectly complete method table.
fn infer_impl_attachment_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let base_expr = xs.get(1)?;
  let base = resolve_type_value(base_expr, scope_types)?;
  let impl_values = xs
    .iter()
    .skip(2)
    .map(|value| resolve_impl_annotation(value, scope_types))
    .collect::<Option<Vec<_>>>()?;
  attach_impls_to_type(base.as_ref(), base_expr, impl_values)
}

fn attach_impls_to_type(
  base: &CalcitTypeAnnotation,
  base_expr: &Calcit,
  impl_values: Vec<Arc<CalcitImpl>>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if impl_values.is_empty() {
    return None;
  }

  match base {
    CalcitTypeAnnotation::StructDef(struct_def) => {
      let mut attached = struct_def.as_ref().to_owned();
      attached.impls.extend(impl_values);
      Some(Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(attached))))
    }
    CalcitTypeAnnotation::EnumDef(enum_def) => {
      let mut attached = enum_def.as_ref().to_owned();
      let mut impls = attached.impls().to_vec();
      impls.extend(impl_values);
      attached.set_impls(impls);
      Some(Arc::new(CalcitTypeAnnotation::EnumDef(Arc::new(attached))))
    }
    CalcitTypeAnnotation::Struct(struct_def, args) => {
      let mut attached = struct_def.as_ref().to_owned();
      attached.impls.extend(impl_values);
      Some(Arc::new(CalcitTypeAnnotation::Struct(Arc::new(attached), args.clone())))
    }
    CalcitTypeAnnotation::Enum(enum_def, args) => {
      let mut attached = enum_def.as_ref().to_owned();
      let mut impls = attached.impls().to_vec();
      impls.extend(impl_values);
      attached.set_impls(impls);
      Some(Arc::new(CalcitTypeAnnotation::Enum(Arc::new(attached), args.clone())))
    }
    CalcitTypeAnnotation::TypeRef(_, args) => {
      // The expression's source distinguishes a definition value from an
      // instance whose schema refers to that same nominal definition.
      let source_definition = match base_expr {
        Calcit::Import(CalcitImport { ns, def, .. }) => program::lookup_def_code(ns, def),
        Calcit::Symbol { sym, info, .. } => program::lookup_def_code(&info.at_ns, sym),
        _ => None,
      };
      let is_definition_value = source_definition.as_ref().is_some_and(code_resolves_to_nominal_type_def);
      if let Some(mut attached) = base.resolve_to_struct() {
        attached.impls.extend(impl_values);
        if is_definition_value {
          Some(Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(attached))))
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Struct(Arc::new(attached), args.clone())))
        }
      } else if let Some(mut attached) = base.resolve_to_enum() {
        let mut impls = attached.impls().to_vec();
        impls.extend(impl_values);
        attached.set_impls(impls);
        if is_definition_value {
          Some(Arc::new(CalcitTypeAnnotation::EnumDef(Arc::new(attached))))
        } else {
          Some(Arc::new(CalcitTypeAnnotation::Enum(Arc::new(attached), args.clone())))
        }
      } else {
        None
      }
    }
    _ => None,
  }
}

/// Preserve a nominal method contract through origin-qualified trait lowering.
pub(super) fn lowered_trait_method_signature(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitFnTypeAnnotation>> {
  let receiver_type = resolve_type_value(xs.get(3)?, scope_types)?;
  let receiver_traits = super::trait_list_for_receiver(receiver_type.as_ref(), scope_types);
  let trait_def = match xs.get(1)? {
    Calcit::Trait(definition) => definition.as_ref().clone(),
    // A declared capability is a source contract, not an evaluated impl.
    // Compare it with the same source origin; concrete receivers below still
    // require the exact evaluated nominal identity for implementation lookup.
    Calcit::Import(import) if receiver_traits.is_some() => {
      lookup_source_backed_trait_def(&import.ns, &import.def)?.with_definition_ref(&import.ns, &import.def)
    }
    Calcit::Import(import) => match program::lookup_runtime_ready(&import.ns, &import.def) {
      // Dispatch compares evaluated nominal identities. A fresh source
      // placeholder cannot stand in for an already evaluated trait here.
      Some(Calcit::Trait(definition)) => definition.as_ref().clone(),
      Some(_) => return None,
      None => lookup_source_backed_trait_def(&import.ns, &import.def)?.with_definition_ref(&import.ns, &import.def),
    },
    local @ Calcit::Local(_) => resolve_type_value(local, scope_types)?.as_trait_definition()?.clone(),
    _ => return None,
  };
  let method_name = match xs.get(2)? {
    Calcit::Tag(name) => name.ref_str(),
    Calcit::Symbol { sym, .. } | Calcit::Str(sym) => sym.as_ref(),
    _ => return None,
  };
  let matching_count = if let Some(traits) = receiver_traits {
    // A listed bound counts as is, so duplicates stay ambiguous. A trait that is
    // only required by a listed bound is also proven, as in surface method lookup.
    let direct = traits.iter().filter(|candidate| candidate.has_same_origin(&trait_def)).count();
    if direct > 0 {
      direct
    } else {
      let reachable = reachable_dispatch_traits(&traits).ok()?;
      reachable.iter().filter(|candidate| candidate.has_same_origin(&trait_def)).count()
    }
  } else {
    get_impls_from_type(receiver_type.as_ref())?
      .iter()
      .filter(|candidate| candidate.implements_trait(&trait_def))
      .count()
  };
  if matching_count != 1 {
    return None;
  }
  let method_type = trait_def
    .method_index(method_name)
    .and_then(|index| trait_def.method_types.get(index))?;
  super::resolve_trait_method_type(&trait_def, method_type.clone()).resolve_to_nonoptional_fn()
}

/// Resolve one selected method contract for both surface and spread calls.
pub(super) fn method_call_signature(
  head: &Calcit,
  arguments: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitFnTypeAnnotation>> {
  let Calcit::Method(method_name, calcit::MethodKind::Invoke(receiver_hint) | calcit::MethodKind::ExternalInvoke(receiver_hint)) = head
  else {
    return None;
  };
  let receiver_type = arguments
    .first()
    .and_then(|receiver| resolve_type_value(receiver, scope_types))
    .unwrap_or_else(|| receiver_hint.clone());
  let method_type = if let Some(traits) = super::trait_list_for_receiver(receiver_type.as_ref(), scope_types) {
    selected_trait_method(&traits, method_name).map(|candidate| candidate.method_type)?
  } else {
    let impls = get_impls_from_type(receiver_type.as_ref())?;
    let method = find_method_entry_for_type(receiver_type.as_ref(), &impls, method_name)?;
    // A core method shares the receiver-bound contract of its direct call, so
    // `.each xs f` relates elements and callback exactly like `each xs f`.
    if let Calcit::Fn { info, .. } = method
      && let Some(signature) = checked_method_signature(info, arguments, scope_types)
    {
      return Some(signature);
    }
    if let Calcit::Proc(proc) = method {
      let (namespace, definition) = proc.get_ns_def();
      let schema = program::lookup_def_schema(namespace, definition);
      if schema.as_function().is_some() {
        schema
      } else {
        infer_type_from_expr(method, scope_types)?
      }
    } else {
      infer_type_from_expr(method, scope_types)?
    }
  };
  method_type.resolve_to_nonoptional_fn()
}

pub(super) fn checked_method_signature(
  info: &calcit::CalcitFn,
  arguments: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitFnTypeAnnotation>> {
  if info.def_ns.as_ref() != calcit::CORE_NS {
    return None;
  }
  let contract = resolve_checked_call_contract(&info.def_ns, &info.name, arguments, scope_types)?;
  let expected_types = contract.expected_types?;
  if expected_types.len() != arguments.len() || info.rest_type.is_some() {
    return None;
  }
  let declared = program::lookup_def_schema(&info.def_ns, &info.name);
  let schema_fn = declared.resolve_to_fn();
  let selected_case = schema_fn
    .as_deref()
    .and_then(|fn_annot| super::checked_call_contract::select_fn_case(fn_annot, &info.def_ns, arguments, scope_types));
  let where_bounds = selected_case.as_deref().map(|case| case.where_bounds.clone()).unwrap_or_else(|| {
    if info.where_bounds.is_empty() {
      schema_fn.map_or_else(|| info.where_bounds.clone(), |s| s.where_bounds.clone())
    } else {
      info.where_bounds.clone()
    }
  });
  Some(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: info.generics.clone(),
    where_bounds,
    arg_types: expected_types,
    return_type: contract.return_type,
    fn_kind: SchemaKind::Fn,
    rest_type: None,
    features: Arc::new(HashSet::new()),
  }))
}

/// Surface and lowered methods share argument proof and result substitution.
fn infer_typed_method_result<'a>(
  signature: &CalcitFnTypeAnnotation,
  arguments: impl Iterator<Item = &'a Calcit>,
  scope_types: &ScopeTypes,
) -> Arc<CalcitTypeAnnotation> {
  let arguments = arguments.collect::<Vec<_>>();
  let projected;
  let (arguments, signature) = if arguments
    .iter()
    .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  {
    let original = CalcitList::from(arguments.iter().copied().cloned().collect::<Vec<_>>().as_slice());
    let Ok(contract) = super::expanded_call_contract(signature, &original) else {
      return calcit::DYNAMIC_TYPE.clone();
    };
    projected = contract;
    (projected.0.iter().collect::<Vec<_>>(), &projected.1)
  } else {
    (arguments, signature)
  };
  let arity = signature.call_arity();
  if arguments.len() < arity.min || arity.max.is_some_and(|max| arguments.len() > max) {
    return calcit::DYNAMIC_TYPE.clone();
  }
  let Some(actual_types) = arguments
    .iter()
    .map(|argument| resolve_type_value(argument, scope_types))
    .collect::<Option<Vec<_>>>()
  else {
    return calcit::DYNAMIC_TYPE.clone();
  };
  let Some(receiver_bindings) = actual_types
    .first()
    .and_then(|receiver| method_receiver_bindings(receiver, signature, Some(scope_types)))
  else {
    return calcit::DYNAMIC_TYPE.clone();
  };
  // Freshen every callee variable before binding the receiver. Substituting
  // caller types first could capture a same-named, still-unbound method generic.
  // Implicit trait self variables participate in the same call proof.
  let mut generics = signature.generics.as_ref().clone();
  generics.extend(receiver_bindings.keys().cloned());
  let mut expected_types = signature.arg_types.clone();
  expected_types.extend(signature.rest_type.iter().cloned());
  expected_types.push(signature.return_type.clone());
  let mut proof = scope_types.call_type_proof(&generics, &expected_types, &actual_types);
  prepare_generic_call_inputs(
    &mut proof,
    &generics,
    &signature.arg_types,
    signature.rest_type.as_ref(),
    arguments
      .iter()
      .zip(&actual_types)
      .enumerate()
      .filter_map(|(index, (argument, actual))| {
        let expected = signature.arg_types.get(index).or(signature.rest_type.as_ref())?;
        Some((*argument, actual.as_ref(), expected.as_ref()))
      }),
  );
  let mut deferred_empty_args = Vec::new();
  for (index, (argument, actual)) in arguments.iter().zip(&actual_types).enumerate() {
    let Some(expected) = signature.arg_types.get(index).or(signature.rest_type.as_ref()) else {
      return calcit::DYNAMIC_TYPE.clone();
    };
    if super::empty_container_has_no_type_evidence(argument, expected.as_ref()) {
      if actual.contains_never() {
        deferred_empty_args.push((actual, expected));
      }
      continue;
    }
    if !proof.prove(actual.as_ref(), expected.as_ref()).is_proven() {
      return calcit::DYNAMIC_TYPE.clone();
    }
  }
  for (actual, expected) in deferred_empty_args {
    if !proof.prove(actual.as_ref(), expected.as_ref()).is_proven() {
      return calcit::DYNAMIC_TYPE.clone();
    }
  }
  for bound in signature.where_bounds.iter() {
    let variable = CalcitTypeAnnotation::TypeVar(bound.name.clone());
    if !proof
      .result(&variable)
      .is_some_and(|actual| scope_types.proves_trait_bound(&actual, &bound.as_type_annotation()))
    {
      return calcit::DYNAMIC_TYPE.clone();
    }
  }
  invocation_return_type(signature, proof.result_or_open(&signature.return_type), false)
}

/// Infer the return type of a built-in proc call expression.
///
/// Extracted from the large `Calcit::Proc` arm of `infer_type_from_expr` for clarity.
fn infer_proc_call_return_type(proc: &CalcitProc, xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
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
    return Some(core_option_type(Arc::new(CalcitTypeAnnotation::String)));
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
    return Some(core_option_type(Arc::new(CalcitTypeAnnotation::EnumDef(Arc::new(definition)))));
  }
  if matches!(proc, CalcitProc::NativeTraitNew)
    && let Some(trait_def) = infer_trait_value(xs, scope_types)
  {
    return Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Trait(Arc::new(trait_def))))));
  }
  if matches!(proc, CalcitProc::NativeImplNew)
    && let Some(impl_def) = infer_impl_value(xs, scope_types)
  {
    return Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Impl(Arc::new(impl_def))))));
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
      && let Some(expected) = super::type_checking::specialize_collection_fold_expected_types(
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
      core_option_type(element_type.clone())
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
    return Some(core_option_type(val_type.clone()));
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
    return Some(Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![record_type, Arc::new(CalcitTypeAnnotation::String)]),
    )));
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
fn infer_directory_result(xs: &CalcitList, scope: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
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
fn infer_collection_growth(proc: &CalcitProc, xs: &CalcitList, scope: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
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

fn infer_macro_call_return_type(
  ns: &str,
  def: &str,
  signature: &calcit::MacroSignature,
  call_args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let min = signature.required_inputs.len();
  let max = min + signature.optional_inputs.len();
  if call_args.len() < min
    || (signature.rest_input.is_none() && call_args.len() > max)
    || call_args.iter().any(super::type_checking::may_rebind_local)
  {
    return None;
  }

  if ns == calcit::CORE_NS && program::has_bundled_core_source() {
    let lowered = match def {
      "let" => super::try_lower_core_let_macro(call_args, ns),
      "cond" => super::native_macros::try_lower_core_cond_macro(call_args, ns),
      "->" => super::native_macros::try_lower_core_thread_first_macro(call_args),
      "->>" => super::native_macros::try_lower_core_thread_last_macro(call_args),
      "if-not" => super::native_macros::try_lower_core_if_not_macro(call_args, ns),
      "when" => super::native_macros::try_lower_core_when_macro(call_args, ns),
      "when-not" => super::native_macros::try_lower_core_when_not_macro(call_args, ns),
      "let-some?" => super::native_macros::try_lower_core_let_some_macro(call_args, ns),
      "{}" => super::try_lower_core_map_macro(call_args),
      _ => None,
    };
    if let Some(lowered) = lowered {
      return infer_type_from_expr(&lowered, scope_types);
    }
  }

  let calcit::MacroExpansionType::Expr(expected) = &signature.expansion else {
    return None;
  };
  let tail_polymorphic_rest = super::is_tail_polymorphic_rest_input(signature);
  let macro_generics: HashSet<&Arc<str>> = signature.generics.iter().collect();
  let mut matched_macro_vars: HashSet<Arc<str>> = HashSet::new();
  let mut bindings = HashMap::new();
  for (idx, arg) in call_args.iter().enumerate() {
    let Some(contract) = super::macro_input_contract(signature, idx) else {
      continue;
    };
    match contract {
      calcit::MacroSyntaxType::Syntax => {}
      calcit::MacroSyntaxType::SyntaxSymbol => {
        if !matches!(arg, Calcit::Symbol { .. }) {
          return None;
        }
      }
      calcit::MacroSyntaxType::SyntaxList => {
        if !matches!(arg, Calcit::List(_)) {
          return None;
        }
      }
      calcit::MacroSyntaxType::Expr(param) => {
        if tail_polymorphic_rest && idx >= max && idx + 1 < call_args.len() {
          continue;
        }
        let actual = infer_type_from_expr(arg, scope_types)?;
        if matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic)
          || !actual.as_ref().compatible_with_bindings(param.as_ref(), &mut bindings)
        {
          return None;
        }
        for v in signature.generics.iter() {
          if param.any_component(|item| matches!(item, CalcitTypeAnnotation::TypeVar(name) if name == v)) {
            matched_macro_vars.insert(v.clone());
          }
        }
      }
    }
  }

  let has_unbound_macro_var = expected.any_component(|annotation| {
    matches!(annotation, CalcitTypeAnnotation::TypeVar(name) if macro_generics.contains(name) && !matched_macro_vars.contains(name))
  });
  if has_unbound_macro_var {
    return None;
  }
  Some(expected.substitute_type_vars(&bindings))
}

fn quasiquote_item_proves_syntax(node: &Calcit, scope_types: &ScopeTypes) -> bool {
  let syntax_ty = CalcitTypeAnnotation::Syntax(Arc::new(calcit::MacroSyntaxType::Syntax));
  let list_syntax_ty = CalcitTypeAnnotation::List(Arc::new(syntax_ty.clone()));
  match node {
    Calcit::Symbol { .. }
    | Calcit::Tag(_)
    | Calcit::Str(_)
    | Calcit::Number(_)
    | Calcit::Bool(_)
    | Calcit::Nil
    | Calcit::Unit
    | Calcit::CirruQuote(_)
    | Calcit::Syntax(_, _)
    | Calcit::Proc(_)
    | Calcit::Import(_)
    | Calcit::Local(_) => true,
    Calcit::List(items) => match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::MacroInterpolate, _)) => items
        .get(1)
        .and_then(|expr| resolve_type_value(expr, scope_types))
        .is_some_and(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) && ty.is_proven_for(&syntax_ty)),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "~" => items
        .get(1)
        .and_then(|expr| resolve_type_value(expr, scope_types))
        .is_some_and(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) && ty.is_proven_for(&syntax_ty)),
      Some(Calcit::Syntax(CalcitSyntax::MacroInterpolateSpread, _)) => items
        .get(1)
        .and_then(|expr| resolve_type_value(expr, scope_types))
        .is_some_and(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) && ty.is_proven_for(&list_syntax_ty)),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "~@" => items
        .get(1)
        .and_then(|expr| resolve_type_value(expr, scope_types))
        .is_some_and(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) && ty.is_proven_for(&list_syntax_ty)),
      _ => items.iter().all(|item| quasiquote_item_proves_syntax(item, scope_types)),
    },
    _ => false,
  }
}

fn infer_quasiquote_type(template: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let syntax_arc = || Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(calcit::MacroSyntaxType::Syntax)));
  match template {
    Calcit::List(items) => match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::MacroInterpolate, _)) => items.get(1).and_then(|expr| resolve_type_value(expr, scope_types)),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "~" => items.get(1).and_then(|expr| resolve_type_value(expr, scope_types)),
      Some(Calcit::Syntax(CalcitSyntax::MacroInterpolateSpread, _)) => None,
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "~@" => None,
      _ => {
        if items.iter().all(|item| quasiquote_item_proves_syntax(item, scope_types)) {
          Some(Arc::new(CalcitTypeAnnotation::List(syntax_arc())))
        } else {
          Some(Arc::new(CalcitTypeAnnotation::List(calcit::DYNAMIC_TYPE.clone())))
        }
      }
    },
    _ if quasiquote_item_proves_syntax(template, scope_types) => Some(syntax_arc()),
    _ => None,
  }
}

fn infer_homogeneous_type<'a>(values: impl Iterator<Item = &'a Calcit>, scope_types: &ScopeTypes) -> Arc<CalcitTypeAnnotation> {
  let syntax_type = || Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(calcit::MacroSyntaxType::Syntax)));
  let mut inferred: Option<Arc<CalcitTypeAnnotation>> = None;
  let mut saw_syntax = false;
  for value in values {
    let Some(next) = resolve_type_value(value, scope_types) else {
      return calcit::DYNAMIC_TYPE.clone();
    };
    if matches!(next.as_ref(), CalcitTypeAnnotation::Dynamic) {
      return calcit::DYNAMIC_TYPE.clone();
    }
    saw_syntax |= super::checked_call_contract::is_syntax_member(&next);
    match &inferred {
      Some(current)
        if matches!(current.as_ref(), CalcitTypeAnnotation::Fn(_)) && matches!(next.as_ref(), CalcitTypeAnnotation::Fn(_)) =>
      {
        // Function inputs are contravariant: retain a common callable contract,
        // not an invariant equality requirement on every parameter annotation.
        if current.is_proven_for(next.as_ref()) {
          inferred = Some(next);
        } else if !next.is_proven_for(current.as_ref()) {
          return calcit::DYNAMIC_TYPE.clone();
        }
      }
      // A fresh relation binds one type variable to another, so `'A` and `'B`
      // would prove each other. Distinct generic members are heterogeneous,
      // e.g. `[] a b` in a `Tuple A B` constructor stays an open List.
      Some(current) if (current.contains_type_var() || next.contains_type_var()) && current != &next => {
        return calcit::DYNAMIC_TYPE.clone();
      }
      Some(current) if !current.as_ref().is_proven_for(next.as_ref()) || !next.as_ref().is_proven_for(current.as_ref()) => {
        let syntax = syntax_type();
        let impl_family = Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("impl"))));
        let trait_family = Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("trait"))));
        let struct_def_family = Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("struct-def"))));
        let enum_def_family = Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("enum-def"))));
        let struct_family = Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::tag("struct"))));
        let is_struct_def_val = |t: &CalcitTypeAnnotation| {
          matches!(t, CalcitTypeAnnotation::StructDef(_))
            || matches!(t, CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), Calcit::Tag(tg) if tg.ref_str() == "struct-def"))
        };
        let is_enum_def_val = |t: &CalcitTypeAnnotation| {
          matches!(t, CalcitTypeAnnotation::EnumDef(_))
            || matches!(t, CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), Calcit::Tag(tg) if tg.ref_str() == "enum-def"))
        };
        if saw_syntax && current.as_ref().is_proven_for(&syntax) && next.as_ref().is_proven_for(&syntax) {
          inferred = Some(syntax);
        } else if current.as_ref().is_proven_for(&impl_family) && next.as_ref().is_proven_for(&impl_family) {
          inferred = Some(impl_family);
        } else if current.as_ref().is_proven_for(&trait_family) && next.as_ref().is_proven_for(&trait_family) {
          inferred = Some(trait_family);
        } else if is_struct_def_val(current.as_ref()) && is_struct_def_val(next.as_ref()) {
          inferred = Some(struct_def_family);
        } else if is_enum_def_val(current.as_ref()) && is_enum_def_val(next.as_ref()) {
          inferred = Some(enum_def_family);
        } else if current.as_ref().is_proven_for(&struct_family) && next.as_ref().is_proven_for(&struct_family) {
          inferred = Some(struct_family);
        } else {
          return calcit::DYNAMIC_TYPE.clone();
        }
      }
      Some(_) => {}
      None => inferred = Some(next),
    }
  }
  // No members supply no inhabitant, not an explicitly open value. Carry the
  // bottom member type through aliases and wrappers using ordinary relations.
  inferred.unwrap_or_else(|| crate::calcit::type_annotation::NEVER_TYPE.clone())
}

thread_local! {
  static INFERRED_DEFINITIONS: RefCell<HashSet<(String, String)>> = RefCell::new(HashSet::new());
}

fn infer_definition_value_type(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let key = (ns.to_owned(), def.to_owned());
  let entered = INFERRED_DEFINITIONS.with(|definitions| definitions.borrow_mut().insert(key.clone()));
  if !entered {
    return Some(calcit::DYNAMIC_TYPE.clone());
  }

  let inferred = infer_definition_value_type_inner(ns, def);
  INFERRED_DEFINITIONS.with(|definitions| {
    definitions.borrow_mut().remove(&key);
  });
  inferred
}

/// Generated callables have no source entry; retain their checked compiled
/// contract for both ordinary calls and first-class/spread-call inference.
fn lookup_definition_value_schema(ns: &str, def: &str) -> Arc<CalcitTypeAnnotation> {
  let schema = program::lookup_def_schema(ns, def);
  if !program::has_def_code(ns, def) {
    program::lookup_compiled_def(ns, def)
      .map(|compiled| compiled.schema)
      .unwrap_or(schema)
  } else {
    schema
  }
}

fn infer_definition_value_type_inner(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let schema = lookup_definition_value_schema(ns, def);

  // A declaration has a stable source origin. Re-running its constructor
  // during inference would mint unrelated runtime IDs on every lookup.
  let schema_allows_trait_metadata = matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic)
    || matches!(schema.as_ref(), CalcitTypeAnnotation::Custom(value)
      if matches!(value.as_ref(), Calcit::Tag(tag) if tag.ref_str() == "trait"));
  if schema_allows_trait_metadata && let Some(definition) = lookup_source_backed_trait_def(ns, def) {
    return Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Trait(Arc::new(
      definition.with_definition_ref(ns, def),
    ))))));
  }

  // Data definitions keep `:dynamic` as their value schema because their
  // concrete shape is declared in the source form. Resolve the nominal name
  // before looking at compiled metadata: preprocessing a `defstruct` can
  // temporarily expose an implementation helper, which must not replace the
  // source-owned definition object or conflate it with an instance type.
  let schema_is_data_definition_marker = match schema.as_ref() {
    CalcitTypeAnnotation::Dynamic => true,
    CalcitTypeAnnotation::Custom(value) => {
      matches!(value.as_ref(), Calcit::Tag(tag) if matches!(tag.ref_str(), "struct-def" | "enum-def"))
    }
    _ => false,
  };
  if schema_is_data_definition_marker {
    let named_type = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])));
    let source_is_nominal = program::lookup_def_code(ns, def).is_some_and(|code| code_resolves_to_nominal_type_def(&code));
    if source_is_nominal {
      if let Some(definition) = named_type.resolve_to_enum() {
        return Some(Arc::new(CalcitTypeAnnotation::EnumDef(Arc::new(definition))));
      }
      if let Some(definition) = named_type.resolve_to_struct() {
        return Some(Arc::new(CalcitTypeAnnotation::StructDef(Arc::new(definition))));
      }
      return Some(named_type);
    }
  }

  let explicitly_dynamic =
    matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic) && !crate::snapshot::schema_annotation_is_missing(&schema);

  // Static data/trait/impl declarations carry richer metadata in their
  // preprocessed value than in the intentionally broad top-level schema.
  // Prefer that concrete metadata so definition values stay distinct from
  // their instance types and imported `impl-traits` calls retain their method table.
  if let Some(compiled) = program::lookup_compiled_def(ns, def)
    && let Some(inferred) = infer_type_from_expr(&compiled.preprocessed_code, &ScopeTypes::new())
  {
    let is_concrete_metadata = matches!(
      inferred.as_ref(),
      CalcitTypeAnnotation::Struct(..)
        | CalcitTypeAnnotation::Enum(..)
        | CalcitTypeAnnotation::StructDef(..)
        | CalcitTypeAnnotation::EnumDef(..)
        | CalcitTypeAnnotation::Trait(..)
    ) || matches!(inferred.as_ref(), CalcitTypeAnnotation::Custom(value) if matches!(value.as_ref(), Calcit::Trait(_) | Calcit::Impl(_)));
    // Trait annotations prove capabilities of values; only Custom(Trait)
    // describes the trait definition itself.
    let is_definition_metadata = matches!(
      inferred.as_ref(),
      CalcitTypeAnnotation::StructDef(..) | CalcitTypeAnnotation::EnumDef(..)
    ) || matches!(inferred.as_ref(), CalcitTypeAnnotation::Custom(value) if matches!(value.as_ref(), Calcit::Trait(_) | Calcit::Impl(_)));
    if is_concrete_metadata && (!explicitly_dynamic || is_definition_metadata) {
      return Some(inferred);
    }
  }

  // Preserve definition descriptors above, but never recover an ordinary
  // value's concrete type through an explicitly open producer contract.
  if explicitly_dynamic {
    return Some(schema);
  }

  if !matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic) {
    return Some(definition_value_schema(ns, def, schema));
  }

  // Data definitions often keep `:dynamic` as their value schema because their concrete field
  // shape lives in the source form. Preserve a named TypeRef here instead of mistaking the
  // synthetic struct prototype used during preprocessing for a runtime struct instance.
  let named_type = Arc::new(CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])));
  if named_type.resolve_to_struct().is_some() || named_type.resolve_to_enum().is_some() {
    return Some(named_type);
  }

  let compiled = program::lookup_compiled_def(ns, def)?;
  match compiled.preprocessed_code {
    Calcit::Fn { info, .. } => Some(definition_value_schema(
      ns,
      def,
      Arc::new(CalcitTypeAnnotation::from_calcit_fn(&info)),
    )),
    Calcit::Proc(proc) => proc.get_type_signature().map(|signature| {
      Arc::new(CalcitTypeAnnotation::from_proc_parts(
        signature.arg_types.clone(),
        signature.return_type.clone(),
        proc.arity(),
      ))
    }),
    value => infer_type_from_expr(&value, &ScopeTypes::new()),
  }
}

/// Infer an expression type from already-preprocessed code without executing it.
/// Local nodes retain their lexical type information, while imports resolve from compiled metadata.
pub fn infer_static_type_from_expr(expr: &Calcit) -> Option<Arc<CalcitTypeAnnotation>> {
  infer_type_from_expr(expr, &ScopeTypes::new())
}

/// Read the static value type of one definition, the same way a resolved
/// reference to it is typed during preprocessing. This is the definition's
/// declared contract, not evidence about any particular use site.
pub fn infer_static_definition_type(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  infer_definition_value_type(ns, def)
}

/// Prove a fixed call from already-processed expressions, without executing them.
/// This uses the compiler's ordinary proof relation, not compatibility matching.
pub fn fixed_call_arguments_are_proven(callable: &Calcit, arguments: &[Calcit]) -> bool {
  let Some(signature) = infer_static_type_from_expr(callable).and_then(|annotation| annotation.resolve_to_nonoptional_fn()) else {
    return false;
  };
  if signature.fn_kind != SchemaKind::Fn
    || signature.rest_type.is_some()
    || !signature.where_bounds.is_empty()
    || signature.arg_types.len() != arguments.len()
    || calcit::trailing_option_arg_count(&signature.arg_types, signature.arg_types.len()) > 0
    || signature
      .arg_types
      .iter()
      .any(|annotation| matches!(annotation.as_ref(), CalcitTypeAnnotation::Nullable(_, NullableOrigin::Inferred)))
  {
    return false;
  }
  let mut bindings = HashMap::new();
  arguments.iter().zip(&signature.arg_types).all(|(argument, expected)| {
    infer_static_type_from_expr(argument).is_some_and(|actual| actual.prove_with_bindings(expected, &mut bindings).is_proven())
  })
}

/// Resolve a declarative core nominal definition through the same value path
/// used by method preprocessing, preserving attached implementations.
pub fn resolve_core_nominal_instance_type(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  if ns != calcit::CORE_NS || !program::lookup_def_code(ns, def).is_some_and(|code| code_resolves_to_nominal_type_def(&code)) {
    return None;
  }
  match resolve_program_value_for_preprocess(ns, def, None)? {
    Calcit::StructDef(struct_def) => Some(Arc::new(CalcitTypeAnnotation::Struct(struct_def, Arc::new(vec![])))),
    Calcit::EnumDef(enum_def) => Some(Arc::new(CalcitTypeAnnotation::Enum(enum_def, Arc::new(vec![])))),
    _ => None,
  }
}

/// Recover the implementation type already present in a compiled definition.
///
/// This deliberately reuses the normal preprocessor output and bottom-up
/// inference. It does not use the source schema as a fallback, so callers can
/// compare the implementation evidence with an incomplete declaration without
/// accidentally treating that declaration as inferred proof.
pub fn infer_compiled_definition_implementation_type(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let compiled = program::lookup_compiled_def(ns, def)?;
  let Calcit::List(items) = &compiled.preprocessed_code else {
    return infer_type_from_expr(&compiled.preprocessed_code, &ScopeTypes::new());
  };

  match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::DefWasmImport, _)) => None,
    Some(Calcit::Syntax(CalcitSyntax::Defn | CalcitSyntax::DefWasmExport, _)) => {
      let Calcit::List(params) = items.get(2)? else {
        return None;
      };
      let mut arg_types = Vec::new();
      let mut rest_type = None;
      let mut spread = false;
      for param in params.iter() {
        match param {
          Calcit::Syntax(CalcitSyntax::ArgSpread, _) => spread = true,
          Calcit::Local(local) if spread => {
            rest_type = Some(local.type_info.clone());
            spread = false;
          }
          Calcit::Local(local) => arg_types.push(local.type_info.clone()),
          _ => return None,
        }
      }
      if spread {
        return None;
      }
      let mut returned = None;
      for form in items.iter().skip(3) {
        if !crate::builtins::syntax::is_function_metadata_hint(form) {
          returned = Some(form);
        }
      }
      // Reconstruct lexical parameter evidence from the compiled definition,
      // including open inputs. Missing scope is not an explicit Dynamic input.
      let mut parameter_scope = ScopeTypes::new();
      bind_pattern_scope(items.get(2)?, &mut parameter_scope);
      let return_type = returned.and_then(|body| resolve_type_value(body, &parameter_scope))?;
      let mut signature = CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types,
        return_type,
        fn_kind: SchemaKind::Fn,
        rest_type,
        features: Arc::new(HashSet::new()),
      };
      if definition_marks_async(ns, def) {
        signature = signature.with_async_invocation();
      }
      Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature))))
    }
    Some(Calcit::Syntax(CalcitSyntax::Defref, _)) => items
      .get(2)
      .and_then(|initializer| resolve_type_value(initializer, &ScopeTypes::new()))
      .map(|inner| Arc::new(CalcitTypeAnnotation::Ref(inner, calcit::FnOpenReasonNote(None)))),
    // `def` expands to its value, so any other list is the value expression
    // itself, e.g. a map literal, not a form whose last item is the value.
    _ => resolve_type_value(&compiled.preprocessed_code, &ScopeTypes::new()),
  }
}

// ---------------------------------------------------------------------------
// Specialised inference helpers
// ---------------------------------------------------------------------------

/// Anonymous enum schemas do not describe their control/payload slots. Inspect
/// the actual reducer implementation instead of trusting a declared Enum return.
fn shortcut_payload_is_proven(expr: &Calcit, accumulator: &Arc<CalcitTypeAnnotation>, scope_types: &ScopeTypes) -> bool {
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
fn infer_shortcut_fold_return(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() != 5 {
    return None;
  }
  let args = xs.drop_left();
  let expected =
    super::type_checking::specialize_collection_fold_expected_types(&args, scope_types, &vec![calcit::DYNAMIC_TYPE.clone(); 4])?;
  let accumulator = expected.get(1)?.clone();
  let default = resolve_type_value(xs.get(3)?, scope_types)?;
  let proven = |actual: &Arc<CalcitTypeAnnotation>, expected: &Arc<CalcitTypeAnnotation>| {
    scope_types
      .call_type_proof(&[], std::slice::from_ref(expected), std::slice::from_ref(actual))
      .prove(actual, expected)
      .is_proven()
  };
  if !proven(&default, &accumulator) || super::contains_dynamic_type(&accumulator) {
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

fn infer_enum_annotation(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 3 {
    return None;
  }
  let enum_arg = xs.get(1)?;
  let enum_proto = resolve_enum_value(enum_arg, scope_types)?;
  infer_enum_annotation_with_proto(xs, enum_proto, scope_types)
}

fn infer_enum_annotation_with_proto(
  xs: &CalcitList,
  enum_proto: CalcitEnumDef,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 3 {
    return None;
  }
  let tag_arg = xs.get(2);

  if enum_proto.generics().is_empty() {
    return Some(Arc::new(CalcitTypeAnnotation::enum_type(Arc::new(enum_proto))));
  }

  let applied_args = infer_enum_applied_args(&enum_proto, tag_arg, xs.iter().skip(3), scope_types).unwrap_or_else(|| {
    enum_proto
      .generics()
      .iter()
      .map(|_| calcit::DYNAMIC_TYPE.clone())
      .collect::<Vec<_>>()
  });
  Some(Arc::new(CalcitTypeAnnotation::Enum(Arc::new(enum_proto), Arc::new(applied_args))))
}

/// Resolve declaration-owned names before substituting caller-owned arguments.
/// Construction and matching must read the same nominal payload contract.
pub(crate) fn resolve_enum_payload_type(definition: &CalcitEnumDef, payload: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  match definition.definition_ref().and_then(|name| name.rsplit_once('/')) {
    Some((declaring_ns, _)) => resolve_namespace_type_refs_for_body(payload, declaring_ns),
    None => payload,
  }
}

fn infer_enum_applied_args<'a>(
  enum_proto: &CalcitEnumDef,
  tag_arg: Option<&Calcit>,
  payload_args: impl Iterator<Item = &'a Calcit>,
  scope_types: &ScopeTypes,
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if enum_proto.generics().is_empty() {
    return Some(vec![]);
  }

  let tag_name = match tag_arg? {
    Calcit::Tag(tag) => tag.ref_str(),
    _ => return None,
  };
  let variant = enum_proto.find_variant_by_name(tag_name)?;
  let payload_args = payload_args.collect::<Vec<_>>();
  if payload_args.len() != variant.arity() {
    return None;
  }
  // Payload parameters belong to the enum declaration. A caller's spelling
  // aliases may resolve captured names, but cannot capture these quantifiers.
  let mut payload_scope = scope_types.clone();
  payload_scope.bind_generics(enum_proto.generics());
  let expected_types = variant
    .payload_types()
    .iter()
    .map(|expected| resolve_local_type_refs_for_body(resolve_enum_payload_type(enum_proto, expected.clone()), &payload_scope))
    .collect::<Vec<_>>();
  let actual_types = payload_args
    .into_iter()
    .map(|payload| resolve_type_value(payload, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()))
    .collect::<Vec<_>>();
  // Constructor variables belong to the enum, not to a same-named caller
  // generic nested in a payload. Reuse the call proof's fresh binder scope.
  let mut proof = scope_types.call_type_proof(enum_proto.generics(), &expected_types, &actual_types);
  proof.prepare_inputs(
    actual_types
      .iter()
      .zip(&expected_types)
      .map(|(actual, expected)| (actual.as_ref(), expected.as_ref())),
  );
  for (expected, actual) in expected_types.iter().zip(&actual_types) {
    if !proof.prove(actual, expected).is_proven() {
      return None;
    }
  }

  // Calls may transport an open argument alongside a captured caller generic.
  // A stored payload must independently satisfy the inferred type: an open
  // peer cannot borrow T from another payload of the same constructor.
  let instantiated = expected_types
    .iter()
    .map(|expected| proof.result_or_open(expected))
    .collect::<Vec<_>>();
  let mut payload_proof = scope_types.call_type_proof(&[], &instantiated, &actual_types);
  for (expected, actual) in instantiated.iter().zip(&actual_types) {
    if !payload_proof.prove(actual, expected).is_proven() {
      return None;
    }
  }

  let used = crate::calcit::type_annotation::free_type_variable_names(variant.payload_types());
  Some(
    enum_proto
      .generics()
      .iter()
      .map(|name| {
        if used.contains(name) {
          proof.result_or_open(&CalcitTypeAnnotation::TypeVar(name.clone()))
        } else {
          crate::calcit::type_annotation::NEVER_TYPE.clone()
        }
      })
      .collect(),
  )
}

fn infer_struct_get_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 3 {
    return None;
  }
  let struct_arg = xs.get(1)?;
  let field_arg = xs.get(2)?;
  let field_name = extract_field_name(field_arg)?;
  infer_struct_field_type(struct_arg, field_name, scope_types)
}

/// Infer the return type of `&struct:nth struct_value idx` by looking up the field type at the given index.
fn infer_struct_nth_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 3 {
    return None;
  }
  let struct_arg = xs.get(1)?;
  let idx_arg = xs.get(2)?;
  let idx = match idx_arg {
    Calcit::Number(n) => *n as usize,
    _ => return None,
  };
  let type_info = resolve_type_value(struct_arg, scope_types)?;
  resolve_struct_field_type_by_index(type_info.as_ref(), idx)
}

fn infer_struct_value_literal_type(xs: &CalcitList, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 2 {
    return None;
  }
  let proto_arg = xs.get(1)?;
  let struct_value = resolve_struct_value(proto_arg, scope_types)?;
  infer_struct_value_literal_type_with_proto(xs, struct_value, scope_types)
}

fn infer_struct_value_literal_type_with_proto(
  xs: &CalcitList,
  struct_value: CalcitStructValue,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if xs.len() < 2 {
    return None;
  }
  if struct_value.struct_ref.generics.is_empty() {
    return Some(Arc::new(CalcitTypeAnnotation::struct_type(struct_value.struct_ref)));
  }

  let field_values = collect_struct_literal_values(xs, &struct_value)?;
  let applied_args = infer_struct_applied_args(struct_value.struct_ref.as_ref(), field_values.iter(), scope_types);
  Some(Arc::new(CalcitTypeAnnotation::Struct(
    struct_value.struct_ref,
    Arc::new(applied_args),
  )))
}

fn infer_struct_literal_type(xs: &CalcitList) -> Option<Arc<CalcitTypeAnnotation>> {
  let args = xs.iter().skip(1).map(normalize_static_metadata_form).collect::<Vec<_>>();
  match builtins::structs::new_struct(&args).ok()? {
    Calcit::StructDef(struct_def) => Some(Arc::new(CalcitTypeAnnotation::StructDef(struct_def))),
    _ => None,
  }
}

fn infer_enum_literal_type(xs: &CalcitList) -> Option<Arc<CalcitTypeAnnotation>> {
  let args = xs.iter().skip(1).map(normalize_static_metadata_form).collect::<Vec<_>>();
  match builtins::structs::new_enum(&args).ok()? {
    Calcit::EnumDef(enum_def) => Some(Arc::new(CalcitTypeAnnotation::EnumDef(enum_def))),
    _ => None,
  }
}

pub(crate) fn infer_struct_field_type(
  receiver: &Calcit,
  field_name: &str,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let type_info = resolve_type_value(receiver, scope_types)?;
  resolve_struct_field_type(type_info.as_ref(), field_name)
}

pub(super) fn resolve_struct_field_type(type_info: &CalcitTypeAnnotation, field_name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  let idx = type_info.resolve_to_struct()?.index_of(field_name)?;
  resolve_struct_field_type_by_index(type_info, idx)
}

pub(crate) fn resolve_struct_field_type_by_index(type_info: &CalcitTypeAnnotation, idx: usize) -> Option<Arc<CalcitTypeAnnotation>> {
  if let CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) = type_info {
    return resolve_struct_field_type_by_index(inner, idx);
  }
  let (struct_def, definition_ref) = type_info.resolve_to_struct_with_ref()?;
  let field_type = struct_def.field_types.get(idx)?.clone();
  // Resolve declaration-owned names before substituting caller-owned generic
  // arguments, and use the same contract for reads, writes and construction.
  let field_type = match definition_ref {
    Some((declaring_ns, _)) => resolve_namespace_type_refs_for_body(field_type, &declaring_ns),
    None => field_type,
  };
  let args = match type_info {
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => args.as_slice(),
    _ => &[],
  };
  Some(substitute_declared_generics(&struct_def.generics, args, &field_type))
}

fn substitute_declared_generics(
  declared_generics: &[Arc<str>],
  applied_args: &[Arc<CalcitTypeAnnotation>],
  field_type: &CalcitTypeAnnotation,
) -> Arc<CalcitTypeAnnotation> {
  if declared_generics.is_empty() || applied_args.is_empty() {
    return Arc::new(field_type.to_owned());
  }

  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (name, arg) in declared_generics.iter().zip(applied_args.iter()) {
    bindings.insert(name.to_owned(), arg.to_owned());
  }
  field_type.substitute_type_vars(&bindings)
}

fn infer_struct_applied_args<'a>(
  struct_def: &CalcitStructDef,
  values: impl Iterator<Item = &'a Calcit>,
  scope_types: &ScopeTypes,
) -> Vec<Arc<CalcitTypeAnnotation>> {
  if struct_def.generics.is_empty() {
    return vec![];
  }

  let prototype = CalcitTypeAnnotation::struct_type(Arc::new(struct_def.clone()));
  let fields = values
    .enumerate()
    .filter_map(|(index, value)| {
      let expected = resolve_struct_field_type_by_index(&prototype, index)?;
      // Empty collection literals (`[]`, `{}`, `#{}`) carry no element/entry
      // type evidence on their own, so return-context instantiation leaves
      // unbound container generics open rather than fixing them to `Never`.
      if super::empty_container_has_no_type_evidence(value, expected.as_ref()) {
        return None;
      }
      // A field with no declared generic cannot contribute to its bindings.
      // Its ordinary constructor check still validates the field independently.
      struct_def
        .generics
        .iter()
        .any(|name| expected.contains_type_var_named(name))
        .then(|| {
          (
            expected,
            resolve_type_value(value, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()),
          )
        })
    })
    .collect::<Vec<_>>();
  let expected_types = fields.iter().map(|(expected, _)| expected.clone()).collect::<Vec<_>>();
  let actual_types = fields.iter().map(|(_, actual)| actual.clone()).collect::<Vec<_>>();
  let mut proof = scope_types.call_type_proof(&struct_def.generics, &expected_types, &actual_types);
  proof.prepare_inputs(fields.iter().map(|(expected, actual)| (actual.as_ref(), expected.as_ref())));
  for (expected, actual) in fields {
    if proof.prove(&actual, &expected).is_mismatch() {
      return struct_def.generics.iter().map(|_| calcit::DYNAMIC_TYPE.clone()).collect();
    }
  }

  struct_def
    .generics
    .iter()
    .map(|name| proof.result_or_open(&CalcitTypeAnnotation::TypeVar(name.clone())))
    .collect()
}

pub(super) fn infer_struct_value_annotation(struct_value: &CalcitStructValue, scope_types: &ScopeTypes) -> Arc<CalcitTypeAnnotation> {
  if struct_value.struct_ref.generics.is_empty() {
    Arc::new(CalcitTypeAnnotation::struct_type(struct_value.struct_ref.clone()))
  } else {
    let applied_args = infer_struct_applied_args(struct_value.struct_ref.as_ref(), struct_value.values.iter(), scope_types);
    Arc::new(CalcitTypeAnnotation::Struct(
      struct_value.struct_ref.clone(),
      Arc::new(applied_args),
    ))
  }
}

pub(super) fn collect_struct_literal_values(xs: &CalcitList, struct_value: &CalcitStructValue) -> Option<Vec<Calcit>> {
  if xs.len() < 2 {
    return None;
  }

  let mut values = vec![Calcit::Nil; struct_value.struct_ref.fields.len()];
  let pair_count = (xs.len().saturating_sub(2)) / 2;
  for idx in 0..pair_count {
    let k_idx = idx * 2 + 2;
    let v_idx = k_idx + 1;
    let key = xs.get(k_idx)?;
    let value = xs.get(v_idx)?;
    let field_name = match key {
      Calcit::Tag(tag) => tag.ref_str(),
      Calcit::Symbol { sym, .. } | Calcit::Str(sym) => sym,
      _ => continue,
    };
    if let Some(pos) = struct_value.index_of(field_name) {
      value.clone_into(&mut values[pos]);
    }
  }

  Some(values)
}

pub(crate) fn extract_field_name(field_arg: &Calcit) -> Option<&str> {
  match field_arg {
    Calcit::Tag(tag) => Some(tag.ref_str()),
    Calcit::Str(s) => Some(s.as_ref()),
    Calcit::Symbol { sym, .. } => Some(sym.as_ref()),
    _ => None,
  }
}

// ---------------------------------------------------------------------------
// Value resolution helpers
// ---------------------------------------------------------------------------

pub(crate) fn resolve_program_value_for_preprocess(ns: &str, def: &str, def_id: Option<u32>) -> Option<Calcit> {
  if let Some(value) = program::lookup_runtime_ready(ns, def) {
    return Some(value);
  }
  let call_stack = CallStackList::default();
  // Preserve runtime lookup's existing cache selection. Preparing a missing
  // entry must not initiate a new proof audit of already compiled metadata.
  if program::lookup_compiled_def(ns, def).is_none() && program::has_def_code(ns, def) {
    super::ensure_ns_def_compiled(ns, def, &RefCell::new(vec![]), &call_stack).ok()?;
  }
  let pending = super::PREPROCESS_COMPILE_GUARD.with(|guard| {
    guard
      .borrow()
      .iter()
      .filter_map(|(namespace, definition)| program::lookup_def_id(namespace, definition))
      .collect::<HashSet<_>>()
  });
  if !pending.is_empty() && program::compiled_initializer_has_pending_dependency(ns, def, &pending) {
    // Declaration-based inference can read the nominal shape while its impl
    // is compiling. Executing that attachment now would cache a transient failure.
    return None;
  }
  runner::evaluate_symbol_from_program(def, ns, def_id, &call_stack).ok()
}

pub(crate) fn resolve_enum_value(target: &Calcit, scope_types: &ScopeTypes) -> Option<CalcitEnumDef> {
  resolve_enum_value_inner(target, scope_types, false).0
}

fn resolve_enum_value_inner(target: &Calcit, scope_types: &ScopeTypes, track_completeness: bool) -> (Option<CalcitEnumDef>, bool) {
  fn resolve_named_enum(ns: &str, def: &str, def_id: Option<u32>) -> (Option<CalcitEnumDef>, bool) {
    if !definition_has_pending_impl_compilation(ns, def) {
      match resolve_program_value_for_preprocess(ns, def, def_id) {
        Some(Calcit::EnumDef(enum_def)) => return (Some(enum_def.as_ref().to_owned()), true),
        Some(Calcit::Struct(struct_value)) => return (CalcitEnumDef::from_struct(struct_value).ok(), true),
        _ => {}
      }
    }
    // A trait method can request its own enum while its impl attachment
    // is still compiling. Recover only the declared nominal shape; do not
    // execute the attachment or fabricate its unfinished method table.
    let declared = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])).resolve_to_enum();
    (declared, false)
  }

  match target {
    Calcit::EnumDef(enum_def) => (Some(enum_def.as_ref().to_owned()), true),
    Calcit::Struct(struct_value) => (CalcitEnumDef::from_struct(struct_value.to_owned()).ok(), true),
    Calcit::Symbol { sym, info, .. } if !scope_types.contains_key(sym) => resolve_named_enum(&info.at_ns, sym, None),
    Calcit::Import(CalcitImport { ns, def, def_id, .. }) => resolve_named_enum(ns, def, *def_id),
    _ => {
      let (ty, complete) = if track_completeness {
        resolve_type_and_impl_completeness(target, scope_types)
      } else {
        (resolve_type_value(target, scope_types), false)
      };
      let Some(t) = ty else {
        return (None, false);
      };
      let unwrapped = match t.as_ref() {
        CalcitTypeAnnotation::TypeSlot(name) => match resolve_type_slot(name) {
          Some(slot) => slot,
          None => return (None, false),
        },
        _ => t,
      };
      let is_type_ref =
        matches!(unwrapped.as_ref(), CalcitTypeAnnotation::TypeRef(_, _)) && !is_statically_coherent_nominal_ready(unwrapped.as_ref());
      let resolved = match unwrapped.as_ref() {
        // Definition values stay distinct from enum instances in ordinary type
        // matching. Constructor inference is the one context that deliberately
        // unwraps the definition metadata into its resulting instance type.
        CalcitTypeAnnotation::EnumDef(enum_def) => Some(enum_def.as_ref().to_owned()),
        _ => unwrapped.resolve_to_enum(),
      };
      let is_complete = resolved.is_some() && complete && !is_type_ref;
      (resolved, is_complete)
    }
  }
}

pub(crate) fn resolve_struct_value(target: &Calcit, scope_types: &ScopeTypes) -> Option<CalcitStructValue> {
  resolve_struct_value_inner(target, scope_types, false).0
}

fn resolve_struct_value_inner(
  target: &Calcit,
  scope_types: &ScopeTypes,
  track_completeness: bool,
) -> (Option<CalcitStructValue>, bool) {
  fn declared_prototype(ns: &str, def: &str) -> Option<CalcitStructValue> {
    // An impl can refer back to a constructor while its attachment is still
    // compiling. Retain only the declaration's data shape and identity, as
    // enum constructor resolution does; do not execute the unfinished impl.
    let definition = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![])).resolve_to_struct()?;
    let values = vec![Calcit::Nil; definition.fields.len()];
    Some(CalcitStructValue::from_values(Arc::new(definition), values))
  }
  fn resolve_named_struct(ns: &str, def: &str, def_id: Option<u32>) -> (Option<CalcitStructValue>, bool) {
    if !definition_has_pending_impl_compilation(ns, def) {
      match resolve_program_value_for_preprocess(ns, def, def_id) {
        Some(Calcit::Struct(struct_value)) => return (Some(struct_value), true),
        Some(Calcit::EnumDef(enum_def)) => return (Some(enum_def.to_struct_prototype()), true),
        Some(Calcit::StructDef(struct_def)) => {
          let values = vec![Calcit::Nil; struct_def.fields.len()];
          return (Some(CalcitStructValue::from_values(struct_def, values)), true);
        }
        _ => {}
      }
    }
    (declared_prototype(ns, def), false)
  }
  match target {
    Calcit::Struct(struct_value) => (Some(struct_value.to_owned()), true),
    Calcit::EnumDef(enum_def) => (Some(enum_def.to_struct_prototype()), true),
    Calcit::StructDef(struct_def) => {
      let values = vec![Calcit::Nil; struct_def.fields.len()];
      (Some(CalcitStructValue::from_values(struct_def.to_owned(), values)), true)
    }
    Calcit::Symbol { sym, info, .. } if !scope_types.contains_key(sym) => resolve_named_struct(&info.at_ns, sym, None),
    Calcit::Import(CalcitImport { ns, def, def_id, .. }) => resolve_named_struct(ns, def, *def_id),
    _ => {
      let (ty, complete) = if track_completeness {
        resolve_type_and_impl_completeness(target, scope_types)
      } else {
        (resolve_type_value(target, scope_types), false)
      };
      let Some(t) = ty else {
        return (None, false);
      };
      let is_type_ref = matches!(t.as_ref(), CalcitTypeAnnotation::TypeRef(_, _)) && !is_statically_coherent_nominal_ready(t.as_ref());
      let value = match t.as_ref() {
        // As above, only the explicit struct-construction path unwraps a
        // StructDef or EnumDef into the nominal metadata of the instance being created.
        // Share the bound definition object: a definition created inside a
        // function has no source `definition_ref`, so this lexical binding
        // is the only identity a same-scope annotation can be proven against.
        CalcitTypeAnnotation::StructDef(struct_def) => {
          CalcitStructValue::from_values(struct_def.clone(), vec![Calcit::Nil; struct_def.fields.len()])
        }
        CalcitTypeAnnotation::EnumDef(enum_def) => enum_def.to_struct_prototype(),
        _ => match t.resolve_to_struct() {
          Some(def) => {
            let values = vec![Calcit::Nil; def.fields.len()];
            CalcitStructValue::from_values(Arc::new(def), values)
          }
          None => return (None, false),
        },
      };
      (Some(value), complete && !is_type_ref)
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::calcit::{CalcitFn, CalcitFnArgs, CalcitFnUsageMeta, CalcitLocal, CalcitScope, CalcitSymbolInfo};

  #[test]
  fn callable_return_inference_restores_recursion_guard_on_success_failure_and_unwind() {
    for outcome in 0..3 {
      let result = std::panic::catch_unwind(|| {
        with_callable_return_inference("tests.return-guard", "root", || {
          assert_eq!(with_callable_return_inference("tests.return-guard", "root", || Some(9)), None);
          assert_eq!(with_callable_return_inference("tests.return-guard", "other", || Some(7)), Some(7));
          match outcome {
            0 => Some(3),
            1 => None,
            _ => panic!("return inference cleanup probe"),
          }
        })
      });
      assert_eq!(result.is_err(), outcome == 2);
      if let Ok(value) = result {
        assert_eq!(value, if outcome == 0 { Some(3) } else { None });
      }
      assert_eq!(with_callable_return_inference("tests.return-guard", "root", || Some(5)), Some(5));
    }
  }

  #[test]
  fn directory_read_with_opaque_definitions_does_not_invent_a_result_type() {
    let call = proc_call(
      CalcitProc::NativeFsReadDir,
      vec![
        typed_local("result", Arc::new(CalcitTypeAnnotation::from_tag_name("enum-def"))),
        typed_local("child", Arc::new(CalcitTypeAnnotation::from_tag_name("struct-def"))),
        Calcit::Str(Arc::from("directory")),
        Calcit::Str(Arc::from("read failed")),
      ],
    );
    let Calcit::List(items) = call else {
      panic!("expected a proc call")
    };
    let inferred = infer_proc_call_return_type(&CalcitProc::NativeFsReadDir, &items, &ScopeTypes::new());
    assert_eq!(inferred.as_deref(), Some(&CalcitTypeAnnotation::Dynamic));
  }

  #[test]
  fn directory_read_with_optional_recursive_flag_preserves_result_type() {
    let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let e = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("E")));
    let mut result_schema = CalcitStructDef::from_fields(EdnTag::from("Result"), vec![EdnTag::from("ok"), EdnTag::from("err")]);
    result_schema.generics = Arc::new(vec![Arc::from("T"), Arc::from("E")]);
    let result_def = Arc::new(
      CalcitEnumDef::from_struct(CalcitStructValue {
        struct_ref: Arc::new(result_schema),
        values: Arc::from([Calcit::from(vec![t.to_calcit()]), Calcit::from(vec![e.to_calcit()])]),
      })
      .expect("valid Result enum fixture"),
    );

    let mut path_schema = CalcitStructDef::from_fields(EdnTag::from("FsPath"), vec![EdnTag::from("value")]);
    path_schema.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
    let path_def = Arc::new(path_schema);

    let expected = CalcitTypeAnnotation::Enum(
      result_def.clone(),
      Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Struct(
          path_def.clone(),
          Arc::new(vec![]),
        )))),
        Arc::new(CalcitTypeAnnotation::String),
      ]),
    );

    for args in [
      vec![
        Calcit::EnumDef(result_def.clone()),
        Calcit::StructDef(path_def.clone()),
        Calcit::Str(Arc::from("directory")),
        Calcit::Str(Arc::from("read failed")),
      ],
      vec![
        Calcit::EnumDef(result_def.clone()),
        Calcit::StructDef(path_def.clone()),
        Calcit::Str(Arc::from("directory")),
        Calcit::Str(Arc::from("read failed")),
        Calcit::Bool(true),
      ],
    ] {
      let Calcit::List(items) = proc_call(CalcitProc::NativeFsReadDir, args) else {
        panic!("expected a proc call");
      };
      assert_eq!(
        infer_proc_call_return_type(&CalcitProc::NativeFsReadDir, &items, &ScopeTypes::new()).as_deref(),
        Some(&expected)
      );
    }

    let Calcit::List(too_many_args) = proc_call(
      CalcitProc::NativeFsReadDir,
      vec![
        Calcit::EnumDef(result_def),
        Calcit::StructDef(path_def),
        Calcit::Str(Arc::from("directory")),
        Calcit::Str(Arc::from("read failed")),
        Calcit::Bool(true),
        Calcit::Bool(false),
      ],
    ) else {
      panic!("expected a proc call");
    };
    assert_eq!(
      infer_proc_call_return_type(&CalcitProc::NativeFsReadDir, &too_many_args, &ScopeTypes::new()).as_deref(),
      Some(&CalcitTypeAnnotation::Dynamic)
    );
  }

  fn option_import(ns: &str) -> Calcit {
    Calcit::Import(CalcitImport {
      ns: Arc::from(ns),
      def: Arc::from("Option"),
      info: Arc::new(ImportInfo::Core {
        at_ns: Arc::from("tests.option"),
      }),
      def_id: None,
    })
  }

  fn option_none_construction(ns: &str) -> Calcit {
    Calcit::from(vec![
      Calcit::Proc(CalcitProc::NativeNamedEnumNew),
      option_import(ns),
      Calcit::tag("none"),
    ])
  }

  fn proc_call(proc: CalcitProc, args: Vec<Calcit>) -> Calcit {
    let mut items = Vec::with_capacity(args.len() + 1);
    items.push(Calcit::Proc(proc));
    items.extend(args);
    Calcit::from(items)
  }

  fn typed_local(name: &str, type_info: Arc<CalcitTypeAnnotation>) -> Calcit {
    let sym: Arc<str> = Arc::from(name);
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&sym),
      sym,
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.async"),
        at_def: Arc::from("main!"),
      }),
      location: None,
      type_info,
    })
  }

  #[test]
  fn lowered_trait_contract_requires_unique_nominal_origin_and_proven_arguments() {
    let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let signature = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![generic, Arc::new(CalcitTypeAnnotation::String)],
      return_type: Arc::new(CalcitTypeAnnotation::Number),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    })));
    let origin = Arc::new(CalcitTrait::new_runtime(
      EdnTag::from("Render"),
      vec![EdnTag::from("render")],
      vec![signature.clone()],
    ));
    let foreign = CalcitTrait::new_runtime(EdnTag::from("Render"), vec![EdnTag::from("render")], vec![signature]);
    let receiver = |traits| typed_local("receiver", Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(traits))));
    let call = |receiver, argument| {
      proc_call(
        CalcitProc::NativeTraitCall,
        vec![
          Calcit::Trait(origin.clone()),
          Calcit::Tag(EdnTag::from("render")),
          receiver,
          argument,
        ],
      )
    };
    let matching = receiver(vec![origin.clone()]);
    assert_eq!(
      infer_type_from_expr(&call(matching.clone(), Calcit::Str(Arc::from("prefix"))), &ScopeTypes::new()),
      Some(Arc::new(CalcitTypeAnnotation::Number))
    );
    for invalid in [
      call(receiver(vec![Arc::new(foreign)]), Calcit::Str(Arc::from("prefix"))),
      call(receiver(vec![origin.clone(), origin.clone()]), Calcit::Str(Arc::from("prefix"))),
      call(matching.clone(), Calcit::Number(1.0)),
      call(matching, typed_local("open", calcit::DYNAMIC_TYPE.clone())),
    ] {
      assert_eq!(
        infer_type_from_expr(&invalid, &ScopeTypes::new()),
        Some(calcit::DYNAMIC_TYPE.clone())
      );
    }
  }

  #[test]
  fn method_generic_freshening_does_not_capture_same_named_caller_variables() {
    let variable = |name| Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(name)));
    let caller = variable("U");
    let receiver = typed_local("items", Arc::new(CalcitTypeAnnotation::List(caller.clone())));
    let mut signature = CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![Arc::from("T"), Arc::from("U")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::List(variable("T")))],
      return_type: variable("U"),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    };
    let scope = ScopeTypes::new();
    assert_eq!(
      infer_typed_method_result(&signature, [&receiver].into_iter(), &scope),
      calcit::DYNAMIC_TYPE.clone()
    );
    signature.return_type = variable("T");
    assert_eq!(infer_typed_method_result(&signature, [&receiver].into_iter(), &scope), caller);
    signature.return_type = variable("U");
    signature.arg_types.push(variable("U"));
    let argument = Calcit::Number(7.0);
    assert_eq!(
      infer_typed_method_result(&signature, [&receiver, &argument].into_iter(), &scope),
      Arc::new(CalcitTypeAnnotation::Number)
    );
  }

  #[test]
  fn async_callable_alias_requires_await_for_its_logical_value() {
    let signature = CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![],
      return_type: Arc::new(CalcitTypeAnnotation::String),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    };
    let async_fn = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature.with_async_invocation())));
    let invocation = Calcit::from(vec![typed_local("load-text", async_fn)]);

    let pending = infer_type_from_expr(&invocation, &ScopeTypes::new()).expect("async invocation type");
    assert!(is_pending_async_value(pending.as_ref()));
    assert!(!pending.is_compatible_with(&CalcitTypeAnnotation::String));

    let awaited = Calcit::from(vec![symbol("js-await"), invocation]);
    assert!(matches!(
      infer_type_from_expr(&awaited, &ScopeTypes::new()).as_deref(),
      Some(CalcitTypeAnnotation::String)
    ));
  }

  #[test]
  fn sync_callable_control_keeps_its_logical_return() {
    let sync_fn = Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![],
      Arc::new(CalcitTypeAnnotation::String),
    ));
    let invocation = Calcit::from(vec![typed_local("read-text", sync_fn)]);

    assert!(matches!(
      infer_type_from_expr(&invocation, &ScopeTypes::new()).as_deref(),
      Some(CalcitTypeAnnotation::String)
    ));
  }

  fn symbol(name: &str) -> Calcit {
    Calcit::Symbol {
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.js-ffi"),
        at_def: Arc::from("demo"),
      }),
      location: None,
    }
  }

  fn local(name: &str, type_info: Arc<CalcitTypeAnnotation>) -> Calcit {
    let sym: Arc<str> = Arc::from(name);
    Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&sym),
      sym,
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.js-ffi"),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info,
    })
  }

  fn assert_js_nullish_host_value(value: Option<Arc<CalcitTypeAnnotation>>) {
    assert!(matches!(
      value.as_deref(),
      Some(CalcitTypeAnnotation::Nullable(inner, NullableOrigin::JsHost)) if matches!(inner.as_ref(), CalcitTypeAnnotation::JsObject)
    ));
  }

  #[test]
  fn function_exit_evidence_keeps_tail_transfers_out_of_expression_types() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let recur = |arguments: Vec<Calcit>| {
      let mut call = vec![Calcit::Proc(CalcitProc::Recur)];
      call.extend(arguments);
      Calcit::from(call)
    };
    let branch = |left, right| {
      Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::If, "tests.exits".into()),
        Calcit::Bool(true),
        left,
        right,
      ])
    };
    let parameters = [number.clone()];
    let mut scope = ScopeTypes::new();
    scope.insert(Arc::from("open"), calcit::DYNAMIC_TYPE.clone());
    let transfer = recur(vec![Calcit::Number(2.0)]);
    let live = branch(Calcit::Number(1.0), transfer.clone());
    assert_eq!(infer_function_exit_type(&live, &scope, &parameters), Some(number.clone()));
    assert!(
      resolve_type_value(&live, &scope).is_none(),
      "ordinary expressions do not acquire recur authority"
    );
    assert!(
      infer_function_exit_type(&transfer, &scope, &parameters).is_none(),
      "a cycle is not independent return evidence"
    );
    for invalid in [
      recur(vec![]),
      recur(vec![Calcit::Str("bad".into())]),
      recur(vec![local("open", calcit::DYNAMIC_TYPE.clone())]),
    ] {
      assert!(infer_function_exit_type(&branch(Calcit::Number(1.0), invalid), &scope, &parameters).is_none());
    }
    let open = local("open", calcit::DYNAMIC_TYPE.clone());
    assert_eq!(
      infer_function_exit_type(&branch(open, transfer), &scope, &parameters),
      Some(calcit::DYNAMIC_TYPE.clone())
    );
    assert!(infer_function_exit_type(&branch(Calcit::Number(1.0), Calcit::Str("bad".into())), &scope, &parameters).is_none());
    let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    scope.insert(Arc::from("item"), generic.clone());
    let generic_parameters = [generic.clone()];
    let same_instantiation = branch(Calcit::Number(1.0), recur(vec![local("item", generic)]));
    assert_eq!(
      infer_function_exit_type(&same_instantiation, &scope, &generic_parameters),
      Some(number)
    );
    let changed_instantiation = branch(Calcit::Number(1.0), recur(vec![Calcit::Number(2.0)]));
    assert!(infer_function_exit_type(&changed_instantiation, &scope, &generic_parameters).is_none());
  }

  #[test]
  fn foldl_returns_the_initial_accumulator_type() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let expression = proc_call(
      CalcitProc::Foldl,
      vec![
        local("items", Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::String)))),
        Calcit::Number(0.0),
        local(
          "reducer",
          Arc::new(CalcitTypeAnnotation::from_function_parts(
            vec![number.clone(), Arc::new(CalcitTypeAnnotation::String)],
            number,
          )),
        ),
      ],
    );

    assert!(matches!(
      infer_type_from_expr(&expression, &ScopeTypes::new()).as_deref(),
      Some(CalcitTypeAnnotation::Number)
    ));

    let dynamic_reducer = proc_call(
      CalcitProc::Foldl,
      vec![
        local("items", Arc::new(CalcitTypeAnnotation::Set(Arc::new(CalcitTypeAnnotation::String)))),
        Calcit::Number(0.0),
        local("reducer", Arc::new(CalcitTypeAnnotation::DynFn)),
      ],
    );
    assert!(matches!(
      infer_type_from_expr(&dynamic_reducer, &ScopeTypes::new()).as_deref(),
      Some(CalcitTypeAnnotation::Dynamic)
    ));
  }

  #[test]
  fn dynamic_if_branch_does_not_authorize_a_concrete_merge() {
    assert!(matches!(
      merge_if_branch_types(Arc::new(CalcitTypeAnnotation::Number), calcit::DYNAMIC_TYPE.clone()).as_deref(),
      Some(CalcitTypeAnnotation::Dynamic)
    ));
    assert!(matches!(
      merge_if_branch_types(calcit::DYNAMIC_TYPE.clone(), Arc::new(CalcitTypeAnnotation::Number)).as_deref(),
      Some(CalcitTypeAnnotation::Dynamic)
    ));
    let open_map = Arc::new(CalcitTypeAnnotation::Map(
      calcit::DYNAMIC_TYPE.clone(),
      calcit::DYNAMIC_TYPE.clone(),
    ));
    for (left, right) in [
      (open_map.clone(), calcit::DYNAMIC_TYPE.clone()),
      (calcit::DYNAMIC_TYPE.clone(), open_map),
    ] {
      assert!(matches!(
        merge_if_branch_types(left, right).as_deref(),
        Some(CalcitTypeAnnotation::Dynamic)
      ));
    }
  }

  #[test]
  fn direct_raise_if_branch_preserves_the_live_type() {
    let option_number = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    ));
    let live = local("value", option_number.clone());
    let raise = proc_call(CalcitProc::Raise, vec![Calcit::Str(Arc::from("missing"))]);
    let if_expr = |true_branch: Calcit, false_branch: Calcit| {
      CalcitList::from(&[
        Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.raise")),
        Calcit::Bool(true),
        true_branch,
        false_branch,
      ] as &[Calcit])
    };

    assert_eq!(
      infer_if_return_type(&if_expr(live.clone(), raise.clone()), &ScopeTypes::new()),
      Some(option_number.clone())
    );
    assert_eq!(
      infer_if_return_type(&if_expr(raise.clone(), live.clone()), &ScopeTypes::new()),
      Some(option_number.clone())
    );
    let wrapped = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.raise")),
      Calcit::from(Vec::<Calcit>::new()),
      Calcit::Nil,
      raise.clone(),
    ]);
    assert_eq!(
      infer_function_exit_type(
        &Calcit::List(if_expr(wrapped.clone(), live.clone()).into()),
        &ScopeTypes::new(),
        &[]
      ),
      Some(option_number.clone())
    );
    assert!(expression_definitely_diverges(&Calcit::List(
      if_expr(wrapped.clone(), raise).into()
    )));
    assert!(!expression_definitely_diverges(&Calcit::List(
      if_expr(wrapped, live.clone()).into()
    )));
    assert!(!expression_definitely_diverges(&proc_call(CalcitProc::Recur, vec![])));
    let local_raise = Calcit::from(vec![
      local("raise", calcit::DYNAMIC_TYPE.clone()),
      Calcit::Str(Arc::from("returns")),
    ]);
    assert!(!expression_definitely_diverges(&local_raise));
    assert_ne!(
      infer_if_return_type(&if_expr(live, local("open", calcit::DYNAMIC_TYPE.clone())), &ScopeTypes::new()),
      Some(option_number)
    );
  }

  #[test]
  fn generalized_nominal_branch_joins_refine_never_and_reject_unsound_option_coercion() {
    let never = crate::calcit::type_annotation::NEVER_TYPE.clone();
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let string = Arc::new(CalcitTypeAnnotation::String);
    let dynamic = calcit::DYNAMIC_TYPE.clone();

    let option = |payload| {
      Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Option"),
        Arc::new(vec![payload]),
      ))
    };
    assert_eq!(
      merge_if_branch_types(option(never.clone()), option(number.clone())),
      Some(option(number.clone()))
    );
    assert_eq!(
      merge_if_branch_types(option(number.clone()), option(never.clone())),
      Some(option(number.clone()))
    );
    assert_eq!(
      merge_if_branch_types(option(number.clone()), option(dynamic.clone())),
      Some(option(dynamic.clone()))
    );
    assert!(merge_if_branch_types(option(number.clone()), option(string.clone())).is_none());

    let result = |ok: Arc<CalcitTypeAnnotation>, err: Arc<CalcitTypeAnnotation>| {
      Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Result"),
        Arc::new(vec![ok, err]),
      ))
    };
    assert_eq!(
      merge_if_branch_types(result(number.clone(), never.clone()), result(never.clone(), string.clone())),
      Some(result(number.clone(), string.clone()))
    );
    assert!(
      merge_if_branch_types(
        result(number.clone(), string.clone()),
        result(number.clone(), Arc::new(CalcitTypeAnnotation::Tag))
      )
      .is_none()
    );

    // Raw payload joined with nominal Option<T> must be rejected (unlike internal Nullable(T, Inferred)).
    assert!(merge_if_branch_types(number.clone(), option(number.clone())).is_none());
    let optional_number = Arc::new(CalcitTypeAnnotation::Nullable(number.clone(), NullableOrigin::Inferred));
    assert_eq!(
      merge_if_branch_types(number.clone(), optional_number.clone()),
      Some(optional_number)
    );

    // Custom generic enum (including nested List<Never> containers) joins uniformly.
    let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let e = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("E")));
    let mut choice_schema = CalcitStructDef::from_fields(
      EdnTag::from("Choice"),
      vec![EdnTag::from("left"), EdnTag::from("right"), EdnTag::from("empty")],
    );
    choice_schema.generics = Arc::new(vec![Arc::from("T"), Arc::from("E")]);
    let choice_def = CalcitEnumDef::from_struct(CalcitStructValue {
      struct_ref: Arc::new(choice_schema),
      values: Arc::from([
        Calcit::from(vec![t.to_calcit()]),
        Calcit::from(vec![e.to_calcit()]),
        Calcit::from(Vec::<Calcit>::new()),
      ]),
    })
    .unwrap();
    let choice = |left, right| {
      Arc::new(CalcitTypeAnnotation::Enum(
        Arc::new(choice_def.clone()),
        Arc::new(vec![left, right]),
      ))
    };
    let fold_join = join_return_types(
      choice(never.clone(), never.clone()),
      join_return_types(choice(number.clone(), never.clone()), choice(never.clone(), string.clone())).unwrap(),
    );
    assert_eq!(fold_join, Some(choice(number.clone(), string.clone())));
    assert_eq!(
      merge_if_branch_types(choice(dynamic.clone(), never.clone()), choice(never.clone(), string.clone())),
      Some(choice(dynamic, string.clone()))
    );
    let list = |item| Arc::new(CalcitTypeAnnotation::List(item));
    assert_eq!(
      merge_if_branch_types(
        choice(list(never.clone()), string.clone()),
        choice(list(number.clone()), never.clone())
      ),
      Some(choice(list(number.clone()), string))
    );

    // Generic struct slot joins refine nested Never too.
    let mut box_schema = CalcitStructDef::from_fields(EdnTag::from("Box"), vec![EdnTag::from("items")]);
    box_schema.generics = Arc::new(vec![Arc::from("T")]);
    box_schema.field_types = Arc::new(vec![list(t)]);
    let box_def = Arc::new(box_schema);
    let box_of = |slot| Arc::new(CalcitTypeAnnotation::Struct(box_def.clone(), Arc::new(vec![slot])));
    assert_eq!(
      merge_if_branch_types(box_of(list(never)), box_of(list(number.clone()))),
      Some(box_of(list(number)))
    );
  }

  #[test]
  fn sort_preserves_the_concrete_list_type() {
    let string_list = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)));
    for proc in [CalcitProc::Sort, CalcitProc::NativeListSort] {
      let expression = proc_call(proc, vec![local("items", string_list.clone())]);
      assert_eq!(infer_type_from_expr(&expression, &ScopeTypes::new()), Some(string_list.clone()));
    }
  }

  #[test]
  fn unhinted_callback_retains_a_concrete_literal_return_type() {
    let callback = CalcitList::from(
      &[
        Calcit::Syntax(CalcitSyntax::Defn, Arc::from("tests.callback")),
        symbol("callback"),
        Calcit::from(Vec::<Calcit>::new()),
        Calcit::Str(Arc::from("fallback")),
      ][..],
    );

    let inferred = infer_preprocessed_function_type(&callback);
    let CalcitTypeAnnotation::Fn(signature) = inferred.as_ref() else {
      panic!("an unhinted callback with a literal body should retain a function signature: {inferred:?}");
    };
    assert!(matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::String));
  }

  #[test]
  fn unhinted_zero_arg_macro_retains_macro_kind() {
    let macro_form = CalcitList::from(
      &[
        Calcit::Syntax(CalcitSyntax::Defmacro, Arc::from("tests.callback")),
        symbol("callback"),
        Calcit::from(Vec::<Calcit>::new()),
        Calcit::Str(Arc::from("fallback")),
      ][..],
    );

    let inferred = infer_preprocessed_function_type(&macro_form);
    let CalcitTypeAnnotation::Fn(signature) = inferred.as_ref() else {
      panic!("an unhinted zero-argument macro should retain a macro signature: {inferred:?}");
    };
    assert_eq!(signature.fn_kind, SchemaKind::Macro);
  }

  #[test]
  fn unhinted_empty_function_remains_dynamic() {
    let empty_callback = CalcitList::from(
      &[
        Calcit::Syntax(CalcitSyntax::Defn, Arc::from("tests.callback")),
        symbol("callback"),
        Calcit::from(Vec::<Calcit>::new()),
      ][..],
    );

    assert!(matches!(
      infer_preprocessed_function_type(&empty_callback).as_ref(),
      CalcitTypeAnnotation::DynFn
    ));
  }

  #[test]
  fn unresolved_generic_payload_does_not_authorize_a_static_return() {
    let type_var: Arc<CalcitTypeAnnotation> = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let fn_info = CalcitFn {
      name: Arc::from("find"),
      def_ns: Arc::from(calcit::CORE_NS),
      def_ref: None,
      usage: CalcitFnUsageMeta::default(),
      scope: Arc::new(CalcitScope::default()),
      args: Arc::new(CalcitFnArgs::Args(vec![0])),
      call_shape: crate::calcit::CalcitFnCallShape::fixed(1),
      body: vec![],
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      return_type: Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/Option"),
        Arc::new(vec![type_var.clone()]),
      )),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::List(type_var))],
      rest_type: None,
    };
    let unknown_list = local("xs", calcit::DYNAMIC_TYPE.clone());
    assert!(resolve_generic_return_type(&fn_info, std::iter::once(&unknown_list), &ScopeTypes::new()).is_none());
  }

  #[test]
  fn direct_generic_argument_preserves_a_dynamic_local_boundary() {
    let payload = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let return_type = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Result"),
      Arc::new(vec![payload.clone(), Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("E")))]),
    ));
    let dynamic_value = local("value", calcit::DYNAMIC_TYPE.clone());
    let resolved = resolve_generic_return_type_parts(
      &[Arc::from("T"), Arc::from("E")],
      &[payload],
      None,
      &return_type,
      std::iter::once(&dynamic_value),
      &ScopeTypes::new(),
    )
    .expect("a direct generic argument should retain its Dynamic boundary");
    assert!(matches!(resolved.as_ref(),
      CalcitTypeAnnotation::TypeRef(name, args)
        if name.as_ref() == "calcit.core/Result"
          && matches!(args.as_slice(), [ok, err]
            if matches!(ok.as_ref(), CalcitTypeAnnotation::Dynamic)
              && matches!(err.as_ref(), CalcitTypeAnnotation::Dynamic))));
  }

  #[test]
  fn empty_literal_does_not_erase_a_generic_return_anchor() {
    let payload = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("U")));
    let concrete = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::String)));
    let anchor = local("anchor", concrete.clone());
    let empty = Calcit::from(vec![Calcit::Proc(CalcitProc::List)]);
    let inferred = resolve_generic_return_type_parts(
      &[Arc::from("U")],
      &[payload.clone(), payload.clone()],
      None,
      &payload,
      [&empty, &anchor].into_iter(),
      &ScopeTypes::new(),
    )
    .expect("an empty literal has no member evidence to bind U");
    assert_eq!(inferred, concrete);
    let open = local("open", calcit::DYNAMIC_TYPE.clone());
    let inferred = resolve_generic_return_type_parts(
      &[Arc::from("U")],
      &[payload.clone(), payload.clone()],
      None,
      &payload,
      [&open, &anchor].into_iter(),
      &ScopeTypes::new(),
    )
    .expect("an explicit Dynamic is evidence, unlike an empty literal");
    assert_eq!(inferred, calcit::DYNAMIC_TYPE.clone());
  }

  #[test]
  fn later_dynamic_argument_widens_an_existing_generic_binding() {
    let payload = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let concrete = Calcit::Number(7.0);
    let dynamic_value = local("value", calcit::DYNAMIC_TYPE.clone());
    for arguments in [vec![&concrete, &dynamic_value], vec![&dynamic_value, &concrete]] {
      let inferred = resolve_generic_return_type_parts(
        &[Arc::from("T")],
        &[payload.clone(), payload.clone()],
        None,
        &payload,
        arguments.into_iter(),
        &ScopeTypes::new(),
      )
      .expect("a Dynamic argument must not retain a concrete generic binding");
      assert!(matches!(inferred.as_ref(), CalcitTypeAnnotation::Dynamic));
    }
  }

  #[test]
  fn variadic_generic_schema_preserves_collection_payloads() {
    let key_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("K")));
    let value_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("V")));
    let generic_map = Arc::new(CalcitTypeAnnotation::Map(key_var, value_var));
    let concrete_map = Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::Number),
    ));
    let first = local("first", concrete_map.clone());
    let second = local("second", concrete_map);

    let inferred = resolve_generic_return_type_parts(
      &[Arc::from("K"), Arc::from("V")],
      std::slice::from_ref(&generic_map),
      Some(&generic_map),
      &generic_map,
      [&first, &second].into_iter(),
      &ScopeTypes::new(),
    )
    .expect("generic map payloads should survive fixed and rest arguments");

    assert!(matches!(
      inferred.as_ref(),
      CalcitTypeAnnotation::Map(key, value)
        if matches!(key.as_ref(), CalcitTypeAnnotation::String)
          && matches!(value.as_ref(), CalcitTypeAnnotation::Number)
    ));
  }

  #[test]
  fn generic_return_preserves_a_callers_symbolic_payload() {
    let type_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let generic_list = Arc::new(CalcitTypeAnnotation::List(type_var));
    let items = local("items", generic_list.clone());

    let inferred = resolve_generic_return_type_parts(
      &[Arc::from("T")],
      std::slice::from_ref(&generic_list),
      None,
      &generic_list,
      std::iter::once(&items),
      &ScopeTypes::new(),
    )
    .expect("a generic helper should preserve the caller's symbolic payload");

    assert!(matches!(
      inferred.as_ref(),
      CalcitTypeAnnotation::List(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::TypeVar(name) if name.as_ref() == "T")
    ));
  }

  #[test]
  fn generic_return_preserves_zero_arg_callback_output_and_ordinary_precedence() {
    let value_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("Value")));
    let callback_param = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], value_var.clone()));
    let concrete_map = Arc::new(CalcitTypeAnnotation::Map(
      Arc::new(CalcitTypeAnnotation::Tag),
      Arc::new(CalcitTypeAnnotation::Number),
    ));
    let build = local(
      "build",
      Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], concrete_map.clone())),
    );

    // 1. Sole zero-arg callback evidence resolves the return generic cleanly.
    let inferred = resolve_generic_return_type_parts(
      &[Arc::from("Value")],
      std::slice::from_ref(&callback_param),
      None,
      &value_var,
      std::iter::once(&build),
      &ScopeTypes::new(),
    )
    .expect("zero-arg callback without competing ordinary parameter should instantiate Value");
    assert_eq!(inferred, concrete_map);

    // 2. Ordinary argument takes precedence over a deferred callback return.
    let t_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let deferred_cb = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], t_var.clone()));
    let bad_cb = local(
      "bad",
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![],
        Arc::new(CalcitTypeAnnotation::String),
      )),
    );
    let num_arg = Calcit::Number(17.0);
    let conflict = resolve_generic_return_type_parts(
      &[Arc::from("T")],
      &[deferred_cb.clone(), t_var.clone()],
      None,
      &t_var,
      [&bad_cb, &num_arg].into_iter(),
      &ScopeTypes::new(),
    );
    assert!(conflict.is_none(), "conflicting callback vs ordinary arg must not resolve");

    // 3. Empty ordinary container has no primary evidence, so deferred callback binds T.
    let list_t = Arc::new(CalcitTypeAnnotation::List(t_var.clone()));
    let list_cb_param = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], list_t.clone()));
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let list_number = Arc::new(CalcitTypeAnnotation::List(number.clone()));
    let num_list_cb = local(
      "build_list",
      Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], list_number.clone())),
    );
    let empty_list = proc_call(CalcitProc::List, vec![]);
    let fallback = resolve_generic_return_type_parts(
      &[Arc::from("T")],
      &[list_cb_param, list_t.clone()],
      None,
      &list_t,
      [&num_list_cb, &empty_list].into_iter(),
      &ScopeTypes::new(),
    )
    .expect("empty list ordinary arg should fall back to deferred callback return");
    assert_eq!(fallback, list_number);

    // 4. Payloadless `Option :none` (inferred as `Option Never`) falls back to deferred callback return.
    let option_t = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![t_var.clone()]),
    ));
    let option_never = Arc::new(CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![crate::calcit::type_annotation::NEVER_TYPE.clone()]),
    ));
    let good_num_cb_ty = Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], number.clone()));
    let none_expr = option_none_construction("calcit.core");
    let params = [deferred_cb.clone(), option_t.clone()];
    let mut proof = ScopeTypes::new().call_type_proof(&[Arc::from("T")], &params, &[good_num_cb_ty.clone(), option_never.clone()]);
    prepare_generic_call_inputs(
      &mut proof,
      &[Arc::from("T")],
      &params,
      None,
      [
        (&build, good_num_cb_ty.as_ref(), deferred_cb.as_ref()),
        (&none_expr, option_never.as_ref(), option_t.as_ref()),
      ],
    );
    assert_eq!(proof.result(&t_var), Some(number));
  }

  #[test]
  fn apply_recovers_a_compatible_callable_return_type() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let callable = local(
      "combine",
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![number.clone(), number],
        Arc::new(CalcitTypeAnnotation::String),
      )),
    );
    let arguments = proc_call(CalcitProc::List, vec![Calcit::Number(1.0), Calcit::Number(2.0)]);
    let call = CalcitList::from(&[symbol("apply"), callable, arguments][..]);

    assert!(matches!(
      infer_core_apply_return_type(&call, &ScopeTypes::new()).as_deref(),
      Some(CalcitTypeAnnotation::String)
    ));
  }

  #[test]
  fn apply_does_not_infer_a_return_for_an_optional_callable() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let signature = Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![number],
      Arc::new(CalcitTypeAnnotation::String),
    ));
    let callable = local(
      "maybe-format",
      Arc::new(CalcitTypeAnnotation::Nullable(signature, NullableOrigin::Inferred)),
    );
    let arguments = proc_call(CalcitProc::List, vec![Calcit::Number(1.0)]);
    let call = CalcitList::from(&[symbol("apply"), callable, arguments][..]);

    assert!(infer_core_apply_return_type(&call, &ScopeTypes::new()).is_none());
  }

  #[test]
  fn optional_callable_heads_keep_their_absence_in_return_inference() {
    let signature = Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![Arc::new(CalcitTypeAnnotation::Number)],
      Arc::new(CalcitTypeAnnotation::String),
    ));
    let optional_callable = Arc::new(CalcitTypeAnnotation::Nullable(signature, NullableOrigin::Inferred));
    let direct_call = Calcit::from(vec![local("maybe-format", optional_callable.clone()), Calcit::Number(1.0)]);
    assert_eq!(
      infer_type_from_expr(&direct_call, &ScopeTypes::new()),
      Some(optional_callable.clone())
    );

    let provider = local(
      "provider",
      Arc::new(CalcitTypeAnnotation::from_function_parts(vec![], optional_callable.clone())),
    );
    let nested_call = Calcit::from(vec![Calcit::from(vec![provider]), Calcit::Number(1.0)]);
    assert_eq!(
      infer_type_from_expr(&nested_call, &ScopeTypes::new()),
      Some(optional_callable.clone())
    );

    let slot_name: Arc<str> = Arc::from("optional-callable-regression");
    calcit::push_type_slot_override(slot_name.clone(), optional_callable);
    let alias = Arc::new(CalcitTypeAnnotation::TypeSlot(slot_name.clone()));
    let alias_call = Calcit::from(vec![local("maybe-aliased", alias.clone()), Calcit::Number(1.0)]);
    assert_eq!(infer_type_from_expr(&alias_call, &ScopeTypes::new()), Some(alias));
    calcit::pop_type_slot_override(&slot_name);
  }

  #[test]
  fn apply_preserves_an_async_callable_pending_result() {
    let signature = CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![Arc::new(CalcitTypeAnnotation::String)],
      return_type: Arc::new(CalcitTypeAnnotation::String),
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
    }
    .with_async_invocation();
    let callable = local("load-text", Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature))));
    let arguments = proc_call(CalcitProc::List, vec![Calcit::Str(Arc::from("notes.txt"))]);
    let call = CalcitList::from(&[symbol("apply"), callable, arguments][..]);

    let inferred = infer_core_apply_return_type(&call, &ScopeTypes::new()).expect("async apply result");
    assert!(is_pending_async_value(inferred.as_ref()));
  }

  #[test]
  fn apply_binds_a_generic_callable_return_from_the_list_member() {
    let type_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let callable = local(
      "identity",
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![Arc::from("T")]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![type_var.clone()],
        return_type: type_var,
        fn_kind: SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      }))),
    );
    let arguments = proc_call(CalcitProc::List, vec![Calcit::Number(1.0)]);
    let call = CalcitList::from(&[symbol("apply"), callable, arguments][..]);

    assert!(matches!(
      infer_core_apply_return_type(&call, &ScopeTypes::new()).as_deref(),
      Some(CalcitTypeAnnotation::Number)
    ));
  }

  #[test]
  fn apply_keeps_dynamic_when_a_homogeneous_list_cannot_satisfy_every_parameter() {
    let callable = local(
      "mixed",
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::Number), Arc::new(CalcitTypeAnnotation::String)],
        Arc::new(CalcitTypeAnnotation::Bool),
      )),
    );
    let arguments = proc_call(CalcitProc::List, vec![Calcit::Number(1.0), Calcit::Number(2.0)]);
    let call = CalcitList::from(&[symbol("apply"), callable, arguments][..]);

    assert!(infer_core_apply_return_type(&call, &ScopeTypes::new()).is_none());
  }

  #[test]
  fn apply_keeps_dynamic_for_a_list_without_concrete_member_evidence() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let callable = local(
      "combine",
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![number.clone(), number],
        Arc::new(CalcitTypeAnnotation::String),
      )),
    );
    let arguments = proc_call(CalcitProc::List, vec![Calcit::Number(1.0), Calcit::Str(Arc::from("two"))]);
    let call = CalcitList::from(&[symbol("apply"), callable, arguments][..]);

    assert!(infer_core_apply_return_type(&call, &ScopeTypes::new()).is_none());
  }

  #[test]
  fn apply_keeps_dynamic_when_fixed_arity_cannot_be_proven() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let callable = local(
      "combine",
      Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![number.clone(), number.clone()],
        Arc::new(CalcitTypeAnnotation::String),
      )),
    );
    let unknown_length = local("arguments", Arc::new(CalcitTypeAnnotation::List(number)));
    let too_short = proc_call(CalcitProc::List, vec![Calcit::Number(1.0)]);

    for arguments in [unknown_length, too_short] {
      let call = CalcitList::from(&[symbol("apply"), callable.clone(), arguments][..]);
      assert!(infer_core_apply_return_type(&call, &ScopeTypes::new()).is_none());
    }
  }

  #[test]
  fn apply_allows_unknown_length_for_a_rest_only_callable() {
    let type_var = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let callable = local(
      "collect",
      Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![Arc::from("T")]),
        where_bounds: Arc::new(vec![]),
        arg_types: vec![],
        return_type: Arc::new(CalcitTypeAnnotation::List(type_var.clone())),
        fn_kind: SchemaKind::Fn,
        rest_type: Some(type_var),
        features: Arc::new(HashSet::new()),
      }))),
    );
    let arguments = local(
      "arguments",
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
    );
    let call = CalcitList::from(&[symbol("apply"), callable, arguments][..]);

    assert!(matches!(
      infer_core_apply_return_type(&call, &ScopeTypes::new()).as_deref(),
      Some(CalcitTypeAnnotation::List(item)) if matches!(item.as_ref(), CalcitTypeAnnotation::Number)
    ));
  }

  #[test]
  fn infers_homogeneous_collection_literal_types() {
    let list = proc_call(CalcitProc::List, vec![Calcit::Number(1.0), Calcit::Number(2.0)]);
    let set = proc_call(CalcitProc::Set, vec![Calcit::Str(Arc::from("a")), Calcit::Str(Arc::from("b"))]);
    let map = proc_call(
      CalcitProc::NativeMap,
      vec![
        Calcit::Tag(cirru_edn::EdnTag::new("a")),
        Calcit::Number(1.0),
        Calcit::Tag(cirru_edn::EdnTag::new("b")),
        Calcit::Number(2.0),
      ],
    );

    assert!(matches!(
      infer_static_type_from_expr(&list).as_deref(),
      Some(CalcitTypeAnnotation::List(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)
    ));
    assert!(matches!(
      infer_static_type_from_expr(&set).as_deref(),
      Some(CalcitTypeAnnotation::Set(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::String)
    ));
    assert!(matches!(
      infer_static_type_from_expr(&map).as_deref(),
      Some(CalcitTypeAnnotation::Map(key, value))
        if matches!(key.as_ref(), CalcitTypeAnnotation::Tag) && matches!(value.as_ref(), CalcitTypeAnnotation::Number)
    ));
  }

  #[test]
  fn list_first_inference_preserves_option_result() {
    let list = proc_call(CalcitProc::List, vec![Calcit::Number(1.0), Calcit::Number(2.0)]);
    let first = proc_call(CalcitProc::NativeListFirst, vec![list]);

    assert!(matches!(
      infer_static_type_from_expr(&first).and_then(|t| t.option_payload()).as_deref(),
      Some(CalcitTypeAnnotation::Number)
    ));
    let last = proc_call(
      CalcitProc::NativeListLast,
      vec![proc_call(CalcitProc::List, vec![Calcit::Number(1.0)])],
    );
    assert!(matches!(
      infer_static_type_from_expr(&last).and_then(|t| t.option_payload()).as_deref(),
      Some(CalcitTypeAnnotation::Number)
    ));

    let empty_list = proc_call(CalcitProc::List, vec![]);
    let first_empty = proc_call(CalcitProc::NativeListFirst, vec![empty_list]);
    assert!(matches!(
      infer_static_type_from_expr(&first_empty)
        .and_then(|t| t.option_payload())
        .as_deref(),
      Some(CalcitTypeAnnotation::Never)
    ));
  }

  #[test]
  fn typed_decode_expression_has_declared_target_type() {
    let target = Calcit::Enum(calcit::CalcitEnumValue {
      tag: Arc::new(Calcit::tag("list")),
      extra: vec![Calcit::tag("number")].into(),
      sum_type: None,
    });
    for syntax in [CalcitSyntax::ParseCirruEdnAs, CalcitSyntax::DecodeMapAs] {
      let expression = Calcit::from(vec![
        Calcit::Syntax(syntax, Arc::from(calcit::CORE_NS)),
        Calcit::Str(Arc::from("[] 1 2")),
        target.clone(),
      ]);

      assert!(matches!(
        infer_static_type_from_expr(&expression).as_deref(),
        Some(CalcitTypeAnnotation::List(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)
      ));
    }
  }

  #[test]
  fn safe_typed_decode_expression_has_result_target_type() {
    let target = Calcit::Enum(calcit::CalcitEnumValue {
      tag: Arc::new(Calcit::tag("list")),
      extra: vec![Calcit::tag("number")].into(),
      sum_type: None,
    });
    for syntax in [CalcitSyntax::TryParseCirruEdnAs, CalcitSyntax::TryDecodeMapAs] {
      let expression = Calcit::from(vec![
        Calcit::Syntax(syntax, Arc::from(calcit::CORE_NS)),
        Calcit::Str(Arc::from("[] 1 2")),
        target.clone(),
      ]);

      let inferred = infer_static_type_from_expr(&expression).expect("safe decoder type");
      assert!(matches!(
        inferred.as_ref(),
        CalcitTypeAnnotation::TypeRef(name, args)
          if name.as_ref() == "calcit.core/Result"
            && matches!(args.first().map(AsRef::as_ref), Some(CalcitTypeAnnotation::List(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number))
            && matches!(args.get(1).map(AsRef::as_ref), Some(CalcitTypeAnnotation::String))
      ));
    }
  }

  #[test]
  fn assert_type_expression_has_declared_target_type() {
    let target = Calcit::Enum(calcit::CalcitEnumValue {
      tag: Arc::new(Calcit::tag("list")),
      extra: vec![Calcit::tag("number")].into(),
      sum_type: None,
    });
    let expression = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::AssertType, Arc::from(calcit::CORE_NS)),
      Calcit::Nil,
      target,
    ]);

    assert!(matches!(
      infer_static_type_from_expr(&expression).as_deref(),
      Some(CalcitTypeAnnotation::List(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)
    ));
  }

  #[test]
  fn heterogeneous_collection_and_atom_inference_keep_safe_boundaries() {
    let mixed = proc_call(CalcitProc::List, vec![Calcit::Number(1.0), Calcit::Str(Arc::from("x"))]);
    let atom = proc_call(CalcitProc::Ref, vec![Calcit::Number(1.0)]);

    assert!(matches!(
      infer_static_type_from_expr(&mixed).as_deref(),
      Some(CalcitTypeAnnotation::List(inner)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic)
    ));
    assert!(matches!(
      infer_static_type_from_expr(&atom).as_deref(),
      Some(CalcitTypeAnnotation::Ref(inner, _)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)
    ));
  }

  #[test]
  fn defref_expression_preserves_initializer_type() {
    let expression = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Defref, Arc::from(calcit::CORE_NS)),
      symbol("*counter"),
      Calcit::Number(0.0),
    ]);

    assert!(matches!(
      infer_static_type_from_expr(&expression).as_deref(),
      Some(CalcitTypeAnnotation::Ref(inner, _)) if matches!(inner.as_ref(), CalcitTypeAnnotation::Number)
    ));
  }

  #[test]
  fn js_ffi_reads_and_native_calls_keep_js_nullish_opaque_types() {
    let receiver = local("host", Arc::new(CalcitTypeAnnotation::JsObject));
    let access = Calcit::from(vec![
      Calcit::Method(Arc::from("value"), calcit::MethodKind::Access),
      receiver.clone(),
    ]);
    let optional_access = Calcit::from(vec![
      Calcit::Method(Arc::from("value"), calcit::MethodKind::AccessOptional),
      receiver.clone(),
    ]);
    let native_call = Calcit::from(vec![
      Calcit::Method(Arc::from("read"), calcit::MethodKind::InvokeNative),
      receiver.clone(),
    ]);
    let indexed_read = Calcit::from(vec![symbol("aget"), receiver, Calcit::Str(Arc::from("value"))]);
    let global_call = Calcit::from(vec![symbol("js/Date.now")]);
    let raw_global = Calcit::RawCode(calcit::RawCodeType::Js, Arc::from("Date.now"));
    let raw_global_call = Calcit::from(vec![raw_global.clone()]);

    for expression in [
      access,
      optional_access,
      native_call,
      indexed_read,
      global_call,
      raw_global,
      raw_global_call,
    ] {
      assert_js_nullish_host_value(infer_static_type_from_expr(&expression));
    }

    let opaque = CalcitTypeAnnotation::JsObject;
    assert!(opaque.is_compatible_with(&CalcitTypeAnnotation::JsObject));
    assert!(!opaque.is_compatible_with(&CalcitTypeAnnotation::String));
    assert!(!opaque.is_compatible_with(&CalcitTypeAnnotation::Number));
  }

  #[test]
  fn js_typeof_has_a_concrete_string_result() {
    let value = local("host", js_nullish_host_value_type());
    let typeof_call = Calcit::from(vec![symbol("js/typeof"), value]);
    let processed_typeof_call = Calcit::from(vec![
      Calcit::RawCode(calcit::RawCodeType::Js, Arc::from("typeof")),
      local("host", js_nullish_host_value_type()),
    ]);

    for expression in [typeof_call, processed_typeof_call] {
      assert!(matches!(
        infer_static_type_from_expr(&expression).as_deref(),
        Some(CalcitTypeAnnotation::String)
      ));
    }
  }

  #[test]
  fn common_get_does_not_specialize_struct_fields() {
    let mut struct_def = CalcitStructDef::from_fields(EdnTag::from("User"), vec![EdnTag::from("name")]);
    struct_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
    let user_type = CalcitTypeAnnotation::Struct(Arc::new(struct_def), Arc::new(vec![]));
    let key = Calcit::Tag(EdnTag::from("name"));

    let user_args = CalcitList::from(&[local("user", Arc::new(user_type.clone())), key.clone()] as &[Calcit]);
    assert!(resolve_checked_call_contract(calcit::CORE_NS, "get", &user_args, &ScopeTypes::new()).is_none());
    let optional_args = CalcitList::from(&[
      local(
        "maybe-user",
        Arc::new(CalcitTypeAnnotation::Nullable(Arc::new(user_type), NullableOrigin::Inferred)),
      ),
      key,
    ] as &[Calcit]);
    assert!(
      resolve_checked_call_contract(calcit::CORE_NS, "get", &optional_args, &ScopeTypes::new()).is_none(),
      "nil-joined receivers must be narrowed or converted before nominal lookup"
    );
  }

  #[test]
  fn typed_collection_calls_infer_from_the_checked_contract() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let string = Arc::new(CalcitTypeAnnotation::String);
    let list_type = Arc::new(CalcitTypeAnnotation::List(number.clone()));
    let mapper_type = Arc::new(CalcitTypeAnnotation::from_function_parts(
      vec![number.clone(), number],
      string.clone(),
    ));
    let map_call = CalcitList::from(&[symbol("map-indexed"), local("items", list_type), local("render", mapper_type)] as &[Calcit]);
    assert_eq!(
      infer_return_type_from_compiled_callable(calcit::CORE_NS, "map-indexed", &map_call, &ScopeTypes::new()),
      Some(Arc::new(CalcitTypeAnnotation::List(string)))
    );

    // A provisional mapper output is not the same binder as a caller with
    // the same spelling; equality of the resulting shapes is insufficient.
    let caller_list = Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(
      "MapIndexedOutput",
    )))));
    let unknown_map = CalcitList::from(&[
      symbol("map-indexed"),
      local("items", caller_list.clone()),
      local("unknown-mapper", Arc::new(CalcitTypeAnnotation::DynFn)),
    ] as &[Calcit]);
    assert_ne!(
      infer_return_type_from_compiled_callable(calcit::CORE_NS, "map-indexed", &unknown_map, &ScopeTypes::new()),
      Some(caller_list),
      "unknown mapper output cannot borrow a same-named caller variable"
    );
  }

  #[test]
  fn get_in_stops_before_struct_boundaries() {
    let mut struct_def = CalcitStructDef::from_fields(EdnTag::from("User"), vec![EdnTag::from("name")]);
    struct_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
    let user_type = Arc::new(CalcitTypeAnnotation::Struct(Arc::new(struct_def), Arc::new(vec![])));
    let users_type = Arc::new(CalcitTypeAnnotation::Map(tag_annotation("tag"), user_type.clone()));
    let path = proc_call(
      CalcitProc::List,
      vec![Calcit::Tag(EdnTag::from("user")), Calcit::Tag(EdnTag::from("name"))],
    );
    let call = CalcitList::from(&[symbol("get-in"), local("users", users_type.clone()), path.clone()] as &[Calcit]);

    assert!(
      infer_core_get_in_return_type(&call, &ScopeTypes::new()).is_none(),
      "get-in must not infer through a Struct field"
    );
    assert!(matches!(
      find_struct_lookup_in_literal_path(users_type.as_ref(), &path),
      Some((1, Calcit::Tag(field))) if field.ref_str() == "name"
    ));
    assert!(fully_typed_literal_lookup_path(users_type.as_ref(), &path, &ScopeTypes::new()).is_none());
    assert!(fully_typed_literal_assoc_path(users_type.as_ref(), &path).is_none());

    let empty_path = proc_call(CalcitProc::List, vec![]);
    let empty_call = CalcitList::from(&[symbol("get-in"), local("user", user_type.clone()), empty_path.clone()] as &[Calcit]);
    assert_eq!(
      infer_core_get_in_return_type(&empty_call, &ScopeTypes::new()),
      Some(core_get_in_result_type(user_type.clone())),
      "an empty path does not access a Struct field"
    );
    assert!(fully_typed_literal_lookup_path(user_type.as_ref(), &empty_path, &ScopeTypes::new()).is_none());
    assert!(fully_typed_literal_assoc_path(user_type.as_ref(), &empty_path).is_none());
  }

  #[test]
  fn dissoc_in_keeps_known_map_root() {
    let dynamic_map = Arc::new(CalcitTypeAnnotation::Map(tag_annotation("tag"), calcit::DYNAMIC_TYPE.clone()));
    let nested_map = Arc::new(CalcitTypeAnnotation::Map(
      tag_annotation("tag"),
      Arc::new(CalcitTypeAnnotation::Map(
        Arc::new(CalcitTypeAnnotation::String),
        Arc::new(CalcitTypeAnnotation::Number),
      )),
    ));
    let list_payload_map = Arc::new(CalcitTypeAnnotation::Map(
      tag_annotation("tag"),
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Number))),
    ));
    let path = |items: Vec<Calcit>| proc_call(CalcitProc::List, items);
    let dissoc_in = |base: Arc<CalcitTypeAnnotation>, path: Calcit| {
      let call = CalcitList::from(&[symbol("dissoc-in"), local("data", base), path] as &[Calcit]);
      infer_core_dissoc_in_return_type(&call, &ScopeTypes::new())
    };
    let groups = Calcit::Tag(EdnTag::from("groups"));
    let id = local("id", Arc::new(CalcitTypeAnnotation::String));

    assert_eq!(
      dissoc_in(dynamic_map.clone(), path(vec![groups.clone(), id.clone()])),
      Some(dynamic_map.clone()),
      "re-associating a Dynamic payload keeps Map<Tag, Dynamic>"
    );
    assert_eq!(
      dissoc_in(dynamic_map.clone(), path(vec![groups.clone()])),
      Some(dynamic_map.clone()),
      "a one-step path is dissoc on the Map"
    );
    assert_eq!(
      dissoc_in(nested_map.clone(), path(vec![groups.clone(), id])),
      Some(nested_map),
      "a nested Map payload keeps its own Map contract"
    );
    assert!(
      dissoc_in(list_payload_map, path(vec![groups, Calcit::Number(0.0)])).is_none(),
      "a List payload stays on the open contract"
    );
    assert!(dissoc_in(dynamic_map.clone(), path(vec![])).is_none(), "the empty path stays open");
    assert!(
      dissoc_in(
        dynamic_map,
        local("path", Arc::new(CalcitTypeAnnotation::List(tag_annotation("tag"))))
      )
      .is_none(),
      "a dynamic path stays open"
    );
  }

  #[test]
  fn get_in_recovers_literal_map_path_payload() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let nested_map = Arc::new(CalcitTypeAnnotation::Map(
      tag_annotation("tag"),
      Arc::new(CalcitTypeAnnotation::Map(tag_annotation("tag"), number.clone())),
    ));
    let path = proc_call(
      CalcitProc::List,
      vec![Calcit::Tag(EdnTag::from("session")), Calcit::Tag(EdnTag::from("revision"))],
    );
    let call = CalcitList::from(&[symbol("get-in"), local("store", nested_map), path] as &[Calcit]);

    assert_eq!(
      infer_core_get_in_return_type(&call, &ScopeTypes::new()),
      Some(core_get_in_result_type(number)),
      "a fully typed literal path must preserve its final payload in Result"
    );
  }

  #[test]
  fn typed_literal_paths_require_static_non_struct_hops() {
    let number = Arc::new(CalcitTypeAnnotation::Number);
    let nested_map = Arc::new(CalcitTypeAnnotation::Map(
      tag_annotation("tag"),
      Arc::new(CalcitTypeAnnotation::Map(tag_annotation("tag"), number)),
    ));
    let path = proc_call(
      CalcitProc::List,
      vec![Calcit::Tag(EdnTag::from("user")), Calcit::Tag(EdnTag::from("score"))],
    );

    assert_eq!(
      fully_typed_literal_lookup_path(nested_map.as_ref(), &path, &ScopeTypes::new()).map(|xs| xs.len()),
      Some(2)
    );
    assert_eq!(
      fully_typed_literal_assoc_path(nested_map.as_ref(), &path).map(|xs| xs.len()),
      Some(2)
    );

    let dynamic_map = CalcitTypeAnnotation::Map(tag_annotation("tag"), calcit::DYNAMIC_TYPE.clone());
    assert!(fully_typed_literal_lookup_path(&dynamic_map, &path, &ScopeTypes::new()).is_none());
    assert!(fully_typed_literal_assoc_path(&dynamic_map, &path).is_none());
    let one_step_path = proc_call(CalcitProc::List, vec![Calcit::Tag(EdnTag::from("user"))]);
    assert!(fully_typed_literal_lookup_path(&dynamic_map, &one_step_path, &ScopeTypes::new()).is_some());
    assert!(fully_typed_literal_assoc_path(&dynamic_map, &one_step_path).is_none());

    // Eligibility is a compiler invariant, not a new public key restriction.
    // In particular, an optimizer cannot bind a lexical caller variable.
    for key_type in [
      Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("StateKey"))),
      Arc::new(CalcitTypeAnnotation::String),
      Arc::new(CalcitTypeAnnotation::Number),
    ] {
      let receiver = CalcitTypeAnnotation::Map(key_type, calcit::DYNAMIC_TYPE.clone());
      assert!(fully_typed_literal_lookup_path(&receiver, &one_step_path, &ScopeTypes::new()).is_none());
    }
    let empty_map = CalcitTypeAnnotation::Map(
      crate::calcit::type_annotation::NEVER_TYPE.clone(),
      crate::calcit::type_annotation::NEVER_TYPE.clone(),
    );
    assert!(fully_typed_literal_lookup_path(&empty_map, &one_step_path, &ScopeTypes::new()).is_some());

    let caller_key = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("StateKey")));
    let generic_map = CalcitTypeAnnotation::Map(caller_key.clone(), calcit::DYNAMIC_TYPE.clone());
    let generic_path = proc_call(CalcitProc::List, vec![local("key", caller_key)]);
    assert!(fully_typed_literal_lookup_path(&generic_map, &generic_path, &ScopeTypes::new()).is_some());

    let string_path = proc_call(CalcitProc::List, vec![Calcit::Number(0.0)]);
    assert!(fully_typed_literal_lookup_path(&CalcitTypeAnnotation::String, &string_path, &ScopeTypes::new()).is_some());
    assert!(fully_typed_literal_assoc_path(&CalcitTypeAnnotation::String, &string_path).is_none());
  }

  #[test]
  fn core_let_tail_uses_initializer_evidence_in_lexical_scope() {
    // This constructs the internal lowered representation: a source let usually
    // annotates its local before this inference entrypoint sees it.
    let mut outer = ScopeTypes::new();
    outer.insert(Arc::from("x"), Arc::new(CalcitTypeAnnotation::Number));
    for (initializer, expected) in [
      (Calcit::Number(1.0), Arc::new(CalcitTypeAnnotation::Number)),
      (Calcit::Str(Arc::from("text")), Arc::new(CalcitTypeAnnotation::String)),
      (local("unknown", calcit::DYNAMIC_TYPE.clone()), calcit::DYNAMIC_TYPE.clone()),
    ] {
      let binder = local("x", calcit::DYNAMIC_TYPE.clone());
      let expression = Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.let-scope")),
        Calcit::from(vec![binder.clone(), initializer]),
        binder,
      ]);
      assert_eq!(infer_type_from_expr(&expression, &outer), Some(expected));
    }
  }

  #[test]
  fn preprocessed_match_preserves_merged_branch_type() {
    let option_number = core_type_ref("Option", vec![Arc::new(CalcitTypeAnnotation::Number)]);
    let branch_value = |name: &str| local(name, option_number.clone());
    let match_expr = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Match, Arc::from("tests.match-type")),
      Calcit::Tag(EdnTag::from("some")),
      Calcit::from(vec![Calcit::Tag(EdnTag::from("some")), branch_value("some-result")]),
      Calcit::from(vec![Calcit::Tag(EdnTag::from("none")), branch_value("none-result")]),
    ]);

    assert_eq!(infer_type_from_expr(&match_expr, &ScopeTypes::new()), Some(option_number));
  }

  #[test]
  fn preprocessed_match_skips_only_proven_raise_branches() {
    let option_number = core_type_ref("Option", vec![Arc::new(CalcitTypeAnnotation::Number)]);
    let live = local("value", option_number.clone());
    let raise = proc_call(CalcitProc::Raise, vec![Calcit::Str(Arc::from("missing"))]);
    let match_expr = |first: Calcit, second: Calcit| {
      Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::Match, Arc::from("tests.match-raise")),
        Calcit::Tag(EdnTag::from("some")),
        Calcit::from(vec![Calcit::Tag(EdnTag::from("some")), first]),
        Calcit::from(vec![Calcit::Tag(EdnTag::from("none")), second]),
      ])
    };

    assert_eq!(
      infer_type_from_expr(&match_expr(live.clone(), raise.clone()), &ScopeTypes::new()),
      Some(option_number.clone())
    );
    assert_eq!(
      infer_type_from_expr(&match_expr(raise, live.clone()), &ScopeTypes::new()),
      Some(option_number.clone())
    );
    assert_ne!(
      infer_type_from_expr(&match_expr(live, local("open", calcit::DYNAMIC_TYPE.clone())), &ScopeTypes::new()),
      Some(option_number)
    );
  }

  #[test]
  fn indexed_match_preserves_live_type_without_narrowing_dynamic() {
    let enum_def = CalcitEnumDef::from_struct(CalcitStructValue {
      struct_ref: Arc::new(CalcitStructDef::from_fields(
        EdnTag::from("Status"),
        vec![EdnTag::from("ok"), EdnTag::from("err")],
      )),
      values: Arc::from([Calcit::from(vec![]), Calcit::from(vec![])]),
    })
    .expect("valid enum");
    let option_number = core_type_ref("Option", vec![Arc::new(CalcitTypeAnnotation::Number)]);
    let live = local("value", option_number.clone());
    let raise = proc_call(CalcitProc::Raise, vec![Calcit::Str(Arc::from("missing"))]);
    let branch = |tag: &str, value: Calcit| Calcit::from(vec![Calcit::from(vec![Calcit::Tag(EdnTag::from(tag))]), value]);
    let indexed = |other: Calcit| {
      Calcit::from(vec![
        Calcit::Syntax(CalcitSyntax::Match, Arc::from("tests.match-raise")),
        Calcit::Tag(EdnTag::from("ok")),
        Calcit::EnumDef(Arc::new(enum_def.clone())),
        Calcit::from(vec![branch("ok", live.clone()), branch("err", other), Calcit::Nil]),
      ])
    };

    assert_eq!(
      infer_type_from_expr(&indexed(raise), &ScopeTypes::new()),
      Some(option_number.clone())
    );
    assert_ne!(
      infer_type_from_expr(&indexed(local("open", calcit::DYNAMIC_TYPE.clone())), &ScopeTypes::new()),
      Some(option_number)
    );
  }

  #[test]
  fn struct_preserving_operations_keep_nominal_type_for_required_field_access() {
    let mut struct_def = CalcitStructDef::from_fields(EdnTag::from("User"), vec![EdnTag::from("name")]);
    struct_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]);
    let struct_def = Arc::new(struct_def);
    let user_type = Arc::new(CalcitTypeAnnotation::struct_type(struct_def.clone()));
    let user = local("user", user_type.clone());
    let updater = Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from("updater")),
      sym: Arc::from("updater"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.struct"),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info: Arc::new(CalcitTypeAnnotation::from_function_parts(
        vec![Arc::new(CalcitTypeAnnotation::String)],
        Arc::new(CalcitTypeAnnotation::String),
      )),
    });
    let update_call = CalcitList::from(&[symbol("update"), user, Calcit::Tag(EdnTag::from("name")), updater] as &[Calcit]);

    assert_eq!(
      infer_return_type_from_compiled_callable(calcit::CORE_NS, "update", &update_call, &ScopeTypes::new()),
      Some(user_type.clone())
    );

    let from_map_call = proc_call(
      CalcitProc::NativeStructFromMap,
      vec![Calcit::StructDef(struct_def), Calcit::Map(Default::default())],
    );
    assert_eq!(infer_type_from_expr(&from_map_call, &ScopeTypes::new()), Some(user_type));
  }

  #[test]
  fn typed_struct_updates_preserve_the_receiver_type() {
    let generic: Arc<str> = Arc::from("T");
    let mut struct_def = CalcitStructDef::from_fields(EdnTag::from("Box"), vec![EdnTag::from("value")]);
    struct_def.generics = Arc::new(vec![generic.clone()]);
    struct_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(generic))]);
    let receiver_type = Arc::new(CalcitTypeAnnotation::Struct(
      Arc::new(struct_def),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
    ));
    let receiver = Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from("box")),
      sym: Arc::from("box"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.struct"),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info: receiver_type.clone(),
    });

    for call in [
      proc_call(
        CalcitProc::NativeStructAssoc,
        vec![receiver.clone(), Calcit::Tag(EdnTag::from("value")), Calcit::Str(Arc::from("next"))],
      ),
      proc_call(
        CalcitProc::NativeStructAssocAt,
        vec![
          receiver.clone(),
          Calcit::Number(0.0),
          Calcit::Tag(EdnTag::from("value")),
          Calcit::Str(Arc::from("next")),
        ],
      ),
      proc_call(
        CalcitProc::NativeStructWith,
        vec![receiver.clone(), Calcit::Tag(EdnTag::from("value")), Calcit::Str(Arc::from("next"))],
      ),
      proc_call(
        CalcitProc::NativeStructWithAt,
        vec![
          receiver,
          Calcit::Number(0.0),
          Calcit::Tag(EdnTag::from("value")),
          Calcit::Str(Arc::from("next")),
        ],
      ),
    ] {
      assert_eq!(infer_static_type_from_expr(&call).as_deref(), Some(receiver_type.as_ref()));
    }
  }

  #[test]
  fn enum_constructor_keeps_nominal_type_without_payload_evidence() {
    let generic: Arc<str> = Arc::from("T");
    let struct_def = CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::from("MaybeX"),
      fields: Arc::new(vec![EdnTag::from("none"), EdnTag::from("some")]),
      declaration_fields: None,
      field_types: Arc::new(vec![calcit::DYNAMIC_TYPE.clone(), calcit::DYNAMIC_TYPE.clone()]),
      generics: Arc::new(vec![generic.clone()]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    };
    let enum_def = CalcitEnumDef::from_struct(CalcitStructValue {
      struct_ref: Arc::new(struct_def),
      values: Arc::from([
        Calcit::from(CalcitList::default()),
        Calcit::from(vec![CalcitTypeAnnotation::TypeVar(generic).to_calcit()]),
      ]),
    })
    .expect("valid generic enum fixture");

    let nominal = Arc::new(CalcitTypeAnnotation::Enum(
      Arc::new(enum_def.clone()),
      Arc::new(vec![calcit::DYNAMIC_TYPE.clone()]),
    ));
    let expression = proc_call(CalcitProc::NativeEnumDefinition, vec![local("value", nominal.clone())]);
    assert!(matches!(
      infer_type_from_expr(&expression, &ScopeTypes::new()).and_then(|t| t.option_payload()).as_deref(),
      Some(CalcitTypeAnnotation::EnumDef(definition)) if definition.name() == enum_def.name()
    ));
    for open in [
      Arc::new(CalcitTypeAnnotation::Nullable(nominal, NullableOrigin::Inferred)),
      calcit::DYNAMIC_TYPE.clone(),
    ] {
      let expression = proc_call(CalcitProc::NativeEnumDefinition, vec![local("value", open)]);
      assert!(
        infer_type_from_expr(&expression, &ScopeTypes::new()).is_some_and(|t| t.is_option_type())
          && !matches!(
            infer_type_from_expr(&expression, &ScopeTypes::new())
              .and_then(|t| t.option_payload())
              .as_deref(),
            Some(CalcitTypeAnnotation::EnumDef(_))
          ),
        "nullable or anonymous evidence must not prove a nominal definition"
      );
    }

    let none_call = CalcitList::from(&[
      Calcit::Proc(CalcitProc::NativeNamedEnumNew),
      Calcit::EnumDef(Arc::new(enum_def.clone())),
      Calcit::Tag(EdnTag::from("none")),
    ] as &[Calcit]);
    assert!(matches!(
      infer_enum_annotation(&none_call, &ScopeTypes::new()).as_deref(),
      Some(CalcitTypeAnnotation::Enum(inferred, args))
        if inferred.name() == enum_def.name()
          && matches!(args.first().map(AsRef::as_ref), Some(CalcitTypeAnnotation::Never))
    ));

    let some_call = CalcitList::from(&[
      Calcit::Proc(CalcitProc::NativeNamedEnumNew),
      Calcit::EnumDef(Arc::new(enum_def.clone())),
      Calcit::Tag(EdnTag::from("some")),
      Calcit::Number(1.0),
    ] as &[Calcit]);
    assert!(matches!(
      infer_enum_annotation(&some_call, &ScopeTypes::new()).as_deref(),
      Some(CalcitTypeAnnotation::Enum(inferred, args))
        if inferred.name() == enum_def.name()
          && matches!(args.first().map(AsRef::as_ref), Some(CalcitTypeAnnotation::Number))
    ));

    let some_list_call = CalcitList::from(&[
      Calcit::Proc(CalcitProc::NativeNamedEnumNew),
      Calcit::EnumDef(Arc::new(enum_def.clone())),
      Calcit::Tag(EdnTag::from("some")),
      Calcit::from(vec![Calcit::Proc(CalcitProc::List), Calcit::Number(1.0), Calcit::Number(2.0)]),
    ] as &[Calcit]);
    assert!(matches!(
      infer_enum_annotation(&some_list_call, &ScopeTypes::new()).as_deref(),
      Some(CalcitTypeAnnotation::Enum(inferred, args))
        if inferred.name() == enum_def.name()
          && matches!(
            args.first().map(AsRef::as_ref),
            Some(CalcitTypeAnnotation::List(item)) if matches!(item.as_ref(), CalcitTypeAnnotation::Number)
          )
    ));
  }

  #[test]
  fn inferred_contract_returns_require_actual_free_input_binders() {
    let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let annotation = CalcitTypeAnnotation::from_function_parts(vec![generic.clone()], generic.clone());
    let mut signature = annotation.as_function().unwrap().clone();
    signature.generics = Arc::new(vec![Arc::from("T")]);
    let caller = signature.with_lexical_binders();
    let other = signature.with_lexical_binders();
    let scope = ScopeTypes::new();
    let arguments = [typed_local("input", caller.return_type.clone())];
    let returned = Arc::new(CalcitTypeAnnotation::List(caller.return_type.clone()));
    assert!(contract_return_captures_only_inputs(&returned, arguments.iter(), &scope));
    assert!(!contract_return_captures_only_inputs(
      &Arc::new(CalcitTypeAnnotation::List(other.return_type)),
      arguments.iter(),
      &scope
    ));
    let owned = [typed_local("polymorphic", Arc::new(CalcitTypeAnnotation::Fn(Arc::new(caller))))];
    assert!(!contract_return_captures_only_inputs(&returned, owned.iter(), &scope));
    let unresolved = [typed_local("unresolved", generic.clone())];
    assert!(!contract_return_captures_only_inputs(&generic, unresolved.iter(), &scope));
    assert!(!contract_return_captures_only_inputs(&returned, std::iter::empty(), &scope));
  }

  #[test]
  fn shortcut_payload_preserves_rigid_caller_binders() {
    let generic = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let signature = CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![generic.clone()],
      return_type: generic,
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
      runtime_arity: None,
    };
    let caller = signature.with_lexical_binders();
    let other = signature.with_lexical_binders();
    let mut scope = ScopeTypes::new();
    scope.bind_generics(&caller.generics);
    let accumulator = Arc::new(CalcitTypeAnnotation::List(caller.return_type.clone()));
    for (member, proven) in [
      (caller.return_type, true),
      (other.return_type, false),
      (Arc::new(CalcitTypeAnnotation::Number), false),
      (calcit::DYNAMIC_TYPE.clone(), false),
    ] {
      let expression = proc_call(
        CalcitProc::NativeEnum,
        vec![
          Calcit::Bool(true),
          typed_local("payload", Arc::new(CalcitTypeAnnotation::List(member))),
        ],
      );
      assert_eq!(shortcut_payload_is_proven(&expression, &accumulator, &scope), proven);
    }
  }

  #[test]
  fn enum_constructor_resolves_local_generic_struct_payloads() {
    let generic: Arc<str> = Arc::from("T");
    let mut box_def = CalcitStructDef::from_fields(EdnTag::from("Box"), vec![EdnTag::from("value")]);
    box_def.generics = Arc::new(vec![generic.clone()]);
    box_def.field_types = Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(generic.clone()))]);
    let box_def = Arc::new(box_def);

    let enum_struct = CalcitStructDef {
      field_defaults: Default::default(),
      definition_ref: None,
      name: EdnTag::from("MaybeBox"),
      fields: Arc::new(vec![EdnTag::from("empty"), EdnTag::from("box")]),
      declaration_fields: None,
      field_types: Arc::new(vec![calcit::DYNAMIC_TYPE.clone(), calcit::DYNAMIC_TYPE.clone()]),
      generics: Arc::new(vec![generic.clone()]),
      where_bounds: Arc::new(vec![]),
      impls: vec![],
    };
    let enum_def = CalcitEnumDef::from_struct(CalcitStructValue {
      struct_ref: Arc::new(enum_struct),
      values: Arc::from([
        Calcit::from(CalcitList::default()),
        Calcit::from(vec![
          CalcitTypeAnnotation::TypeRef(Arc::from("Box"), Arc::new(vec![Arc::new(CalcitTypeAnnotation::TypeVar(generic))])).to_calcit(),
        ]),
      ]),
    })
    .expect("valid generic enum fixture");

    let number = Arc::new(CalcitTypeAnnotation::Number);
    let boxed_number = Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&Arc::from("boxed")),
      sym: Arc::from("boxed"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.enum"),
        at_def: Arc::from("demo"),
      }),
      location: None,
      type_info: Arc::new(CalcitTypeAnnotation::Struct(box_def.clone(), Arc::new(vec![number.clone()]))),
    });
    let payloads = [boxed_number];
    let mut scope_types = ScopeTypes::new();
    scope_types.insert(Arc::from("Box"), Arc::new(CalcitTypeAnnotation::StructDef(box_def)));

    assert_eq!(
      infer_enum_applied_args(&enum_def, Some(&Calcit::Tag(EdnTag::from("box"))), payloads.iter(), &scope_types,),
      Some(vec![number.clone()]),
      "a local Box<T> payload should preserve T for the enclosing enum"
    );

    let variable = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
    let caller = CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      generics: Arc::new(vec![Arc::from("T")]),
      where_bounds: Arc::new(vec![]),
      arg_types: vec![variable.clone()],
      return_type: variable,
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(HashSet::new()),
      runtime_arity: None,
    }
    .with_lexical_binders();
    scope_types.bind_generics(&caller.generics);
    assert_eq!(
      infer_enum_applied_args(&enum_def, Some(&Calcit::Tag(EdnTag::from("box"))), payloads.iter(), &scope_types),
      Some(vec![number]),
      "a same-spelled caller binder must not capture the enum's own parameter"
    );
    let Calcit::Local(boxed) = &payloads[0] else { unreachable!() };
    let CalcitTypeAnnotation::Struct(box_def, _) = boxed.type_info.as_ref() else {
      unreachable!()
    };
    let mut generic_box = boxed.clone();
    generic_box.type_info = Arc::new(CalcitTypeAnnotation::Struct(
      box_def.clone(),
      Arc::new(vec![caller.return_type.clone()]),
    ));
    assert_eq!(
      infer_enum_applied_args(
        &enum_def,
        Some(&Calcit::Tag(EdnTag::from("box"))),
        [Calcit::Local(generic_box)].iter(),
        &scope_types
      ),
      Some(vec![caller.return_type]),
      "constructor instantiation transports the caller's rigid identity without rebinding it"
    );
  }

  #[test]
  fn impl_attachment_procs_preserve_nominal_data_types() {
    let method_impl = Arc::new(CalcitImpl {
      name: EdnTag::from("BirdMethods"),
      origin: None,
      fields: Arc::new(vec![EdnTag::from("show")]),
      values: Arc::new(vec![Calcit::Nil]),
      associated_types: Arc::new(vec![]),
    });
    let struct_def = Arc::new(CalcitStructDef::from_fields(
      cirru_edn::EdnTag::from("Bird"),
      vec![cirru_edn::EdnTag::from("name")],
    ));
    let struct_call = proc_call(
      CalcitProc::NativeStructImplTraits,
      vec![Calcit::StructDef(struct_def.clone()), Calcit::Impl(method_impl.clone())],
    );
    assert!(matches!(
      infer_static_type_from_expr(&struct_call).as_deref(),
      Some(CalcitTypeAnnotation::StructDef(inferred))
        if inferred.name == struct_def.name && inferred.impls.iter().any(|item| item.get("show").is_some())
    ));

    let enum_struct = CalcitStructValue {
      struct_ref: Arc::new(CalcitStructDef::from_fields(
        cirru_edn::EdnTag::from("Outcome"),
        vec![cirru_edn::EdnTag::from("ok")],
      )),
      values: Arc::from([Calcit::List(Arc::new(CalcitList::default()))]),
    };
    let enum_def = Arc::new(CalcitEnumDef::from_struct(enum_struct).expect("valid enum fixture"));
    let enum_call = proc_call(
      CalcitProc::NativeEnumImplTraits,
      vec![Calcit::EnumDef(enum_def.clone()), Calcit::Impl(method_impl)],
    );
    assert!(matches!(
      infer_static_type_from_expr(&enum_call).as_deref(),
      Some(CalcitTypeAnnotation::EnumDef(inferred))
        if inferred.name() == enum_def.name() && inferred.impls().iter().any(|item| item.get("show").is_some())
    ));
  }

  #[test]
  fn declared_struct_return_keeps_impl_evidence_from_compiled_body() {
    let method_impl = Arc::new(CalcitImpl {
      name: EdnTag::from("DateImpl"),
      origin: None,
      fields: Arc::new(vec![EdnTag::from("format")]),
      values: Arc::new(vec![Calcit::Nil]),
      associated_types: Arc::new(vec![]),
    });
    let mut declared_struct = CalcitStructDef::from_fields(EdnTag::from("Date0"), vec![EdnTag::from("date")]);
    declared_struct.field_types = Arc::new(vec![calcit::DYNAMIC_TYPE.clone()]);
    let mut attached_struct = declared_struct.clone();
    attached_struct.impls = vec![method_impl];
    let constructed = Calcit::Struct(CalcitStructValue {
      struct_ref: Arc::new(attached_struct),
      values: Arc::from([Calcit::Number(0.0)]),
    });
    let compiled_defn = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Defn, Arc::from("tests.date")),
      symbol("from-ywd"),
      Calcit::from(CalcitList::default()),
      constructed.clone(),
    ]);

    let inferred_body =
      infer_compiled_callable_body_return("tests.date", "from-ywd", &compiled_defn).expect("compiled body return type");
    let declared = Arc::new(CalcitTypeAnnotation::Struct(Arc::new(declared_struct.clone()), Arc::new(vec![])));
    let enriched = enrich_declared_struct_return_with_impls(&declared, &inferred_body).expect("matching nominal impl evidence");
    assert!(matches!(
      enriched.as_ref(),
      CalcitTypeAnnotation::Struct(struct_def, args)
        if args.is_empty()
          && struct_def.fields == declared_struct.fields
          && struct_def.impls.iter().any(|item| item.get("format").is_some())
    ));

    let other = Arc::new(CalcitTypeAnnotation::Struct(
      Arc::new(CalcitStructDef::from_fields(EdnTag::from("Other"), vec![EdnTag::from("date")])),
      Arc::new(vec![]),
    ));
    assert!(
      enrich_declared_struct_return_with_impls(&other, &inferred_body).is_none(),
      "impl evidence must not cross nominal types"
    );

    let diverging_match = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Match, Arc::from("tests.date")),
      Calcit::Tag(EdnTag::from("single")),
      Calcit::from(vec![Calcit::Tag(EdnTag::from("single")), constructed.clone()]),
      Calcit::from(vec![
        Calcit::Tag(EdnTag::from("none")),
        proc_call(CalcitProc::Raise, vec![Calcit::Str(Arc::from("cannot construct"))]),
      ]),
    ]);
    assert_eq!(infer_guaranteed_nominal_impl_return(&diverging_match), Some(inferred_body));

    let mut incompatible_struct = declared_struct;
    incompatible_struct.impls = vec![Arc::new(CalcitImpl {
      name: EdnTag::from("OtherImpl"),
      origin: None,
      fields: Arc::new(vec![EdnTag::from("other")]),
      values: Arc::new(vec![Calcit::Nil]),
      associated_types: Arc::new(vec![]),
    })];
    let incompatible = Calcit::Struct(CalcitStructValue {
      struct_ref: Arc::new(incompatible_struct),
      values: Arc::from([Calcit::Number(0.0)]),
    });
    let ambiguous_match = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::Match, Arc::from("tests.date")),
      Calcit::Tag(EdnTag::from("single")),
      Calcit::from(vec![Calcit::Tag(EdnTag::from("left")), constructed]),
      Calcit::from(vec![Calcit::Tag(EdnTag::from("right")), incompatible]),
    ]);
    assert!(
      infer_guaranteed_nominal_impl_return(&ambiguous_match).is_none(),
      "different alias attachments across live branches are not guaranteed"
    );
  }

  #[test]
  fn core_let_nested_initializer_chain_stays_linear() {
    let build_chain = |depth: usize, leaf: Calcit| {
      let mut current = leaf;
      for level in (0..depth).rev() {
        let name: Arc<str> = Arc::from(format!("x{level}"));
        let idx = CalcitLocal::track_sym(&name);
        let local = Calcit::Local(CalcitLocal {
          idx,
          sym: name,
          info: Arc::new(CalcitSymbolInfo {
            at_ns: Arc::from("tests.let-chain"),
            at_def: Arc::from("chain"),
          }),
          location: None,
          type_info: Arc::new(CalcitTypeAnnotation::Dynamic),
        });
        current = Calcit::from(CalcitList::from(&[
          Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.let-chain")),
          Calcit::from(CalcitList::from(&[local.clone(), current])),
          local,
        ]));
      }
      current
    };

    let number_chain = build_chain(30, Calcit::Number(1.0));
    let (number_ty, number_complete) = resolve_type_and_impl_completeness(&number_chain, &ScopeTypes::new());
    assert_eq!(number_ty.as_deref(), Some(&CalcitTypeAnnotation::Number));
    assert!(!number_complete);

    let widget_def = Arc::new(CalcitStructDef::from_fields(EdnTag::from("Widget"), vec![EdnTag::from("n")]));
    let widget = Calcit::Struct(CalcitStructValue {
      struct_ref: widget_def.clone(),
      values: Arc::from([Calcit::Number(1.0)]),
    });
    let struct_chain = build_chain(30, widget.clone());
    let (struct_ty, struct_complete) = resolve_type_and_impl_completeness(&struct_chain, &ScopeTypes::new());
    assert!(matches!(struct_ty.as_deref(), Some(CalcitTypeAnnotation::Struct(def, _)) if def.name == widget_def.name));
    assert!(struct_complete);

    let mut mixed_chain = widget;
    for level in (0..25).rev() {
      let name: Arc<str> = Arc::from(format!("ignored{level}"));
      let idx = CalcitLocal::track_sym(&name);
      let ignored = Calcit::Local(CalcitLocal {
        idx,
        sym: name,
        info: Arc::new(CalcitSymbolInfo {
          at_ns: Arc::from("tests.let-chain"),
          at_def: Arc::from("mixed"),
        }),
        location: None,
        type_info: Arc::new(CalcitTypeAnnotation::Dynamic),
      });
      let let_proto = Calcit::from(CalcitList::from(&[
        Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.let-chain")),
        Calcit::from(CalcitList::from(&[ignored, mixed_chain])),
        Calcit::StructDef(widget_def.clone()),
      ]));
      mixed_chain = Calcit::from(CalcitList::from(&[
        Calcit::Proc(CalcitProc::NativeStructFromMap),
        let_proto,
        Calcit::Map(Default::default()),
      ]));
    }
    let (mixed_ty, mixed_complete) = resolve_type_and_impl_completeness(&mixed_chain, &ScopeTypes::new());
    assert!(matches!(mixed_ty.as_deref(), Some(CalcitTypeAnnotation::Struct(def, _)) if def.name == widget_def.name));
    assert!(mixed_complete);
  }

  #[test]
  fn pending_imported_nominal_definition_is_not_marked_complete() {
    let _program_state = crate::program::lock_program_test_state();
    let widget_def = Arc::new(CalcitStructDef::from_fields(EdnTag::from("PendingWidget"), vec![EdnTag::from("n")]));
    let import_expr = Calcit::Import(CalcitImport {
      ns: Arc::from("tests.pending-nominal"),
      def: Arc::from("PendingWidget"),
      info: Arc::new(ImportInfo::NsAs {
        alias: Arc::from("pending"),
        at_ns: Arc::from("tests.pending-nominal"),
        at_def: Arc::from("PendingWidget"),
      }),
      def_id: None,
    });
    let (_, complete_without_guard) = resolve_named_nominal_completeness(
      "tests.pending-nominal",
      "PendingWidget",
      None,
      &Calcit::StructDef(widget_def.clone()),
      &ScopeTypes::new(),
    );
    assert!(complete_without_guard);

    struct GuardReset;
    impl Drop for GuardReset {
      fn drop(&mut self) {
        crate::runner::preprocess::PREPROCESS_COMPILE_GUARD.with(|guard| {
          guard
            .borrow_mut()
            .retain(|(ns, def)| !(ns.as_ref() == "tests.pending-nominal" && def.as_ref() == "PendingWidget"));
        });
      }
    }
    crate::runner::preprocess::PREPROCESS_COMPILE_GUARD.with(|guard| {
      guard
        .borrow_mut()
        .insert((Arc::from("tests.pending-nominal"), Arc::from("PendingWidget")));
    });
    let _reset = GuardReset;
    assert!(definition_has_pending_impl_compilation("tests.pending-nominal", "PendingWidget"));
    let (_, complete_while_pending) = resolve_named_nominal_completeness(
      "tests.pending-nominal",
      "PendingWidget",
      None,
      &Calcit::StructDef(widget_def),
      &ScopeTypes::new(),
    );
    assert!(!complete_while_pending);
    assert!(!expr_has_complete_impls(
      &import_expr,
      &CalcitTypeAnnotation::TypeRef(Arc::from("tests.pending-nominal/PendingWidget"), Arc::new(vec![])),
      &ScopeTypes::new()
    ));
  }

  #[test]
  fn core_let_preserves_incompleteness_for_divergent_struct_def_if_join() {
    let _program_state = crate::program::lock_program_test_state();
    let parent_trait = Arc::new(
      CalcitTrait::new(
        EdnTag::from("Parent"),
        vec![EdnTag::from("label")],
        vec![Arc::new(CalcitTypeAnnotation::DynFn)],
      )
      .with_definition_ref("tests.let-join", "Parent"),
    );
    let parent_impl = Arc::new(CalcitImpl {
      name: EdnTag::from("ParentImpl"),
      origin: Some(parent_trait),
      fields: Arc::new(vec![EdnTag::from("label")]),
      values: Arc::new(vec![Calcit::Nil]),
      associated_types: Arc::new(vec![]),
    });
    let widget_def = Arc::new(CalcitStructDef::from_fields(EdnTag::from("Widget0"), vec![EdnTag::from("n")]));
    let decorated_def = Calcit::from(CalcitList::from(&[
      Calcit::Proc(CalcitProc::NativeStructImplTraits),
      Calcit::StructDef(widget_def.clone()),
      Calcit::Impl(parent_impl),
    ]));
    let d_name: Arc<str> = Arc::from("d");
    let d_local = Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(&d_name),
      sym: d_name,
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.let-join"),
        at_def: Arc::from("check"),
      }),
      location: None,
      type_info: Arc::new(CalcitTypeAnnotation::Dynamic),
    });

    let divergent_if = Calcit::from(CalcitList::from(
      &[
        Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.let-join")),
        Calcit::Bool(true),
        decorated_def,
        Calcit::StructDef(widget_def.clone()),
      ][..],
    ));
    let divergent_let = Calcit::from(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.let-join")),
      Calcit::from(CalcitList::from(&[d_local.clone(), divergent_if])),
      d_local.clone(),
    ]));
    let (divergent_ty, divergent_complete) = resolve_type_and_impl_completeness(&divergent_let, &ScopeTypes::new());
    match divergent_ty.as_deref() {
      Some(CalcitTypeAnnotation::StructDef(resolved_def)) => {
        assert_eq!(resolved_def.name, widget_def.name);
        assert!(resolved_def.impls.is_empty());
      }
      other => panic!("expected intersected StructDef, got {other:?}"),
    }
    assert!(!divergent_complete);

    let matching_if = Calcit::from(CalcitList::from(
      &[
        Calcit::Syntax(CalcitSyntax::If, Arc::from("tests.let-join")),
        Calcit::Bool(true),
        Calcit::StructDef(widget_def.clone()),
        Calcit::StructDef(widget_def.clone()),
      ][..],
    ));
    let matching_let = Calcit::from(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from("tests.let-join")),
      Calcit::from(CalcitList::from(&[d_local.clone(), matching_if])),
      d_local,
    ]));
    let (matching_ty, matching_complete) = resolve_type_and_impl_completeness(&matching_let, &ScopeTypes::new());
    match matching_ty.as_deref() {
      Some(CalcitTypeAnnotation::StructDef(resolved_def)) => {
        assert_eq!(resolved_def.name, widget_def.name);
        assert!(resolved_def.impls.is_empty());
      }
      other => panic!("expected complete StructDef, got {other:?}"),
    }
    assert!(matching_complete);
  }

  #[test]
  fn scoped_enum_def_symbol_resolves_struct_prototype_and_preserves_completeness() {
    let _program_state = crate::program::lock_program_test_state();
    let mut choice_schema = CalcitStructDef::from_fields(EdnTag::from("Choice"), vec![EdnTag::from("item")]);
    choice_schema.definition_ref = Some(Arc::from("tests.shadow-enum/Choice"));
    let scoped_enum = Arc::new(
      CalcitEnumDef::from_struct(CalcitStructValue {
        struct_ref: Arc::new(choice_schema),
        values: Arc::from([Calcit::from(vec![CalcitTypeAnnotation::Number.to_calcit()])]),
      })
      .expect("valid EnumDef fixture"),
    );

    let sym = Calcit::Symbol {
      sym: Arc::from("Choice"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.outer"),
        at_def: Arc::from("use-choice"),
      }),
      location: None,
    };

    let mut complete_scope = ScopeTypes::new();
    complete_scope.insert(Arc::from("Choice"), Arc::new(CalcitTypeAnnotation::EnumDef(scoped_enum.clone())));
    let (resolved, is_complete) = resolve_struct_value_inner(&sym, &complete_scope, true);
    let proto = resolved.expect("scoped EnumDef binding must resolve to struct prototype");
    assert_eq!(&proto.struct_ref.name, scoped_enum.name());
    assert_eq!(proto.struct_ref.fields.len(), 1);
    assert!(is_complete);

    let mut incomplete_scope = complete_scope;
    incomplete_scope.mark_incomplete_impls(Arc::from("Choice"));
    let (resolved_incomplete, incomplete_flag) = resolve_struct_value_inner(&sym, &incomplete_scope, true);
    let proto_incomplete = resolved_incomplete.expect("incomplete scoped EnumDef must still resolve prototype");
    assert_eq!(&proto_incomplete.struct_ref.name, scoped_enum.name());
    assert!(!incomplete_flag);
  }

  #[test]
  fn coherent_nominal_parameter_and_type_ref_preserve_impl_completeness() {
    let _program_state = crate::program::lock_program_test_state();
    let coherent_ref: Arc<str> = Arc::from("tests.coherent-unit/CoherentWidget");

    let mut coherent_struct = CalcitStructDef::from_fields(EdnTag::from("CoherentWidget"), vec![EdnTag::from("value")]);
    coherent_struct.definition_ref = Some(coherent_ref);
    let coherent_arc = Arc::new(coherent_struct);
    let coherent_ty = Arc::new(CalcitTypeAnnotation::StructDef(coherent_arc.clone()));

    assert!(is_statically_coherent_nominal_type(&coherent_ty));

    let coherent_val = Arc::new(CalcitTypeAnnotation::struct_type(coherent_arc));
    assert!(is_statically_coherent_nominal_type(&coherent_val));

    let mut scope = ScopeTypes::new();
    scope.bind_parameter(Arc::from("good"), coherent_ty.clone());

    let sym = |name: &str| Calcit::Symbol {
      sym: Arc::from(name),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.coherent-unit"),
        at_def: Arc::from("check"),
      }),
      location: None,
    };

    assert!(
      expr_has_complete_impls(&sym("good"), &coherent_ty, &scope),
      "nominal parameter must retain complete static impls"
    );

    let mut value_scope = ScopeTypes::new();
    value_scope.insert(Arc::from("val-good"), coherent_val.clone());
    assert!(
      expr_has_complete_impls(&sym("val-good"), &coherent_val, &value_scope),
      "nominal StructValue binding must have complete static impls"
    );
  }

  /// #1939 / #1918: both `(value :field)` and `(:field value)` infer the field type
  /// (never the whole struct), return `None` when a field is missing, and do not
  /// intercept ordinary functions typed `Fn Tag (-> R)`.
  #[test]
  fn tag_field_access_forms_infer_field_types_without_struct_false_positive() {
    let mut scope = ScopeTypes::new();
    let mut struct_raw = CalcitStructDef::from_fields(EdnTag::new("Pair"), vec![EdnTag::new("left"), EdnTag::new("right")]);
    struct_raw.field_types = Arc::new(vec![tag_annotation("number"), tag_annotation("string")]);
    let struct_def = Arc::new(struct_raw);
    scope.insert(Arc::from("p"), Arc::new(CalcitTypeAnnotation::struct_type(struct_def)));

    let fn_sig = CalcitTypeAnnotation::from_function_parts(vec![tag_annotation("tag")], tag_annotation("bool"));
    scope.insert(Arc::from("f"), Arc::new(fn_sig));

    let p_local = Calcit::Local(CalcitLocal {
      idx: 0,
      sym: Arc::from("p"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.field"),
        at_def: Arc::from("main"),
      }),
      location: None,
      type_info: scope.get("p").unwrap().clone(),
    });
    let f_local = Calcit::Local(CalcitLocal {
      idx: 1,
      sym: Arc::from("f"),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from("tests.field"),
        at_def: Arc::from("main"),
      }),
      location: None,
      type_info: scope.get("f").unwrap().clone(),
    });

    let postfix_x = Calcit::from(CalcitList::from(&[p_local.clone(), Calcit::Tag(EdnTag::new("left"))]));
    let prefix_y = Calcit::from(CalcitList::from(&[Calcit::Tag(EdnTag::new("right")), p_local.clone()]));
    let missing_postfix = Calcit::from(CalcitList::from(&[p_local.clone(), Calcit::Tag(EdnTag::new("missing"))]));
    let missing_prefix = Calcit::from(CalcitList::from(&[Calcit::Tag(EdnTag::new("missing")), p_local]));
    let fn_call = Calcit::from(CalcitList::from(&[f_local, Calcit::Tag(EdnTag::new("left"))]));

    assert_eq!(infer_type_from_expr(&postfix_x, &scope), Some(tag_annotation("number")));
    assert_eq!(infer_type_from_expr(&prefix_y, &scope), Some(tag_annotation("string")));
    assert_eq!(infer_type_from_expr(&missing_postfix, &scope), None);
    assert_eq!(infer_type_from_expr(&missing_prefix, &scope), None);
    assert_eq!(infer_type_from_expr(&fn_call, &scope), Some(tag_annotation("bool")));
  }
}
