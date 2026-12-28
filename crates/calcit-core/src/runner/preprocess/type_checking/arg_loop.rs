use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use super::super::type_inference::infer_unhinted_callback_signature;
use super::super::{ScopeTypes, gen_check_warning_code_at, resolve_type_value};
use super::*;
use crate::calcit::{self, Calcit, CalcitList, CalcitProc, CalcitSyntax, CalcitTypeAnnotation, LocatedWarning};

/// Core loop shared by `check_user_fn_arg_types`, `check_local_fn_call_arg_types`,
/// and the proc checking path. Walks `(arg, expected_type)` pairs, resolves
/// actual types from `scope_types`, and emits warnings on mismatch.
///
/// `make_warning` is called with `(arg_index_1based, expected_brief, actual_brief, expr_str)`
/// and should return the full warning message string.
pub(super) fn check_arg_types_loop<F>(ctx: CheckContext<'_>, make_warning: F)
where
  F: Fn(usize, &str, &str, String) -> String,
{
  check_arg_types_loop_with_declared(ctx, None, make_warning);
}

pub(super) fn check_arg_types_loop_with_declared<F>(
  ctx: CheckContext<'_>,
  declared: Option<(&str, &Arc<CalcitTypeAnnotation>)>,
  make_warning: F,
) where
  F: Fn(usize, &str, &str, String) -> String,
{
  let broad_slot_owner = super::super::broad_type_evidence::take_call_owner();
  let expanded_args;
  let expanded_types;
  let mut complete_arguments = true;
  let ctx = if ctx.args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    // Keep the original generic/trait context. Only argument shape changes
    // for checking; codegen still sees each original operand exactly once.
    let (arguments, expected_types) = match super::super::type_inference::expand_literal_call_arguments(ctx.args) {
      Ok(arguments) => (arguments, ctx.expected_types.to_vec()),
      Err(_) => {
        super::super::typed_rest_spread_arguments(ctx.expected_types, None, ctx.args).unwrap_or_else(|| {
          // Unknown suffixes cannot erase independently known prefix types.
          // This partial check does not prove bounds that may depend on the suffix.
          complete_arguments = false;
          let prefix = ctx
            .args
            .iter()
            .take_while(|arg| !matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
            .cloned()
            .collect::<Vec<_>>();
          (CalcitList::from(prefix.as_slice()), ctx.expected_types.to_vec())
        })
      }
    };
    expanded_args = arguments;
    expanded_types = expected_types;
    CheckContext {
      args: &expanded_args,
      expected_types: &expanded_types,
      ..ctx
    }
  } else {
    ctx
  };

  let actual_types = ctx
    .args
    .iter()
    .map(|arg| resolve_type_value(arg, ctx.scope_types))
    .collect::<Vec<_>>();
  let actual_context = actual_types.iter().flatten().cloned().collect::<Vec<_>>();
  let mut proof = ctx
    .scope_types
    .call_type_proof(ctx.generics, ctx.expected_types, &actual_context)
    .with_where_bounds(ctx.where_bounds);
  if !ctx.generics.is_empty() {
    super::super::type_inference::prepare_generic_call_inputs(
      &mut proof,
      ctx.generics,
      ctx.expected_types,
      None,
      ctx
        .args
        .iter()
        .zip(&actual_types)
        .enumerate()
        .filter_map(|(index, (argument, actual))| {
          let expected = ctx.expected_types.get(index).or_else(|| {
            ctx
              .expected_types
              .last()
              .filter(|last| matches!(last.as_ref(), CalcitTypeAnnotation::Variadic(_)))
          })?;
          let expected = match expected.as_ref() {
            CalcitTypeAnnotation::Variadic(inner) => inner.as_ref(),
            _ => expected.as_ref(),
          };
          Some((argument, actual.as_deref()?, expected))
        }),
    );
  }
  let output_only_callback_generics = super::super::output_only_callback_generics(ctx.generics, ctx.expected_types, None);
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = output_only_callback_generics
    .iter()
    .filter_map(|name| {
      let variable = CalcitTypeAnnotation::TypeVar(name.clone());
      proof.result(&variable).map(|resolved| (name.clone(), resolved))
    })
    .collect();
  // A later argument may name a wider type, such as a union, that accepts an
  // earlier narrower one; start from that common bound instead of letting
  // the first argument fix the variable (#2608). Argument proof below still
  // checks variance and invariant references.
  for name in ctx.generics {
    if let Some(widened) = proof.widened_input_binding(name) {
      bindings.insert(name.clone(), widened);
    }
  }
  let mut has_arg_mismatch = false;
  for (idx, (arg, expected_type)) in ctx.args.iter().zip(ctx.expected_types.iter()).enumerate() {
    if matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue;
    }

    // Handle variadic argument type
    if let CalcitTypeAnnotation::Variadic(inner_type) = expected_type.as_ref() {
      for (rest_idx, rest_arg) in ctx.args.iter().skip(idx).enumerate() {
        let expected_rest_type = inner_type.substitute_type_vars_with_where_bounds(&bindings, ctx.where_bounds);
        if let Some(actual_type) = actual_types.get(idx + rest_idx).and_then(Option::as_ref) {
          let mut candidate = bindings.clone();
          // Keep the generic until matching so closed bottom bindings can refine.
          let compatible = !proof.prove(actual_type, inner_type).is_mismatch()
            && actual_type.as_ref().compatible_with_bindings(inner_type.as_ref(), &mut candidate);
          let matches = compatible
            || !expected_rest_type.contains_type_var()
              && !may_rebind_local(rest_arg)
              && expression_is_proven_for(rest_arg, &expected_rest_type, ctx.scope_types, false);
          if matches {
            if compatible {
              bindings = candidate;
            }
            let bound_rest_type = inner_type.substitute_type_vars_with_where_bounds(&bindings, ctx.where_bounds);
            if has_known_member_mismatch(rest_arg, &bound_rest_type, ctx.scope_types) {
              has_arg_mismatch = true;
              ctx.emit_warning(idx + rest_idx + 1, bound_rest_type.as_ref(), actual_type.as_ref(), &make_warning);
            }
          } else {
            has_arg_mismatch = true;
            ctx.emit_warning(idx + rest_idx + 1, expected_rest_type.as_ref(), actual_type.as_ref(), &make_warning);
          }
        }
      }
      break;
    }

    if let Some(actual_type) = actual_types.get(idx).cloned().flatten() {
      let callback_needs_inference = matches!(actual_type.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn)
        || matches!(actual_type.as_ref(), CalcitTypeAnnotation::Fn(signature)
          if signature.generics.is_empty() && signature.where_bounds.is_empty()
            && (matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Dynamic) || signature.return_type.contains_type_var()));
      let actual_type = if callback_needs_inference
        && matches!(expected_type.as_ref(), CalcitTypeAnnotation::Fn(_))
        && let Calcit::List(callback) = arg
      {
        infer_unhinted_callback_signature(callback, ctx.scope_types).unwrap_or(actual_type)
      } else {
        actual_type
      };
      let actual_type = callback_tail_tuple_evidence(arg, &actual_type, expected_type, ctx.scope_types).unwrap_or(actual_type);
      super::super::broad_type_evidence::record_argument(broad_slot_owner.as_ref(), idx, expected_type, &actual_type);
      let expected_for_proof = if let Some(signature) = expected_type.resolve_to_nonoptional_fn() {
        let mut input_types = signature.arg_types.clone();
        input_types.extend(signature.rest_type.iter().cloned());
        let input_vars = crate::calcit::type_annotation::free_type_variable_names(&input_types);
        let return_vars = crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&signature.return_type));
        let unbound_deferred = return_vars
          .into_iter()
          .filter(|name| {
            output_only_callback_generics.contains(name)
              && !input_vars.contains(name)
              && proof.result(&CalcitTypeAnnotation::TypeVar(name.clone())).is_none()
          })
          .map(|name| (name, calcit::DYNAMIC_TYPE.clone()))
          .collect::<HashMap<_, _>>();
        if unbound_deferred.is_empty() {
          expected_type.clone()
        } else {
          let mut signature = signature.as_ref().clone();
          // Preserve the return shape and already-established bindings while
          // masking only individually unbound ordinary-argument-owned output slots (#2282).
          signature.return_type = signature.return_type.substitute_free_type_vars(&unbound_deferred);
          Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature)))
        }
      } else {
        expected_type.clone()
      };
      let input_proof = proof.prove(&actual_type, &expected_for_proof);
      let mut resolved_assoc_from_never = false;
      let compatible = if expected_type.resolve_to_nonoptional_fn().is_some() {
        // The call proof was prepared from every argument's safe input
        // evidence. A callback return may validate an already-bound output
        // variable, but it must not create that binding on its own.
        !input_proof.is_mismatch()
      } else if expected_type.contains_type_var() || actual_type.contains_type_var() {
        let mut candidate = bindings.clone();
        let expected_for_compat = if !ctx.where_bounds.is_empty()
          && expected_type.any_component(|node| matches!(node, CalcitTypeAnnotation::AssocType(_, _, _)))
        {
          let mut assoc_bindings = candidate.clone();
          for bound in ctx.where_bounds {
            if !assoc_bindings.contains_key(&bound.name)
              && super::bounds::bound_solely_by_never(ctx.args, ctx.expected_types, None, ctx.scope_types, &bound.name)
            {
              assoc_bindings.insert(bound.name.clone(), crate::calcit::type_annotation::NEVER_TYPE.clone());
              resolved_assoc_from_never = true;
            }
          }
          expected_type.substitute_type_vars_with_where_bounds(&assoc_bindings, ctx.where_bounds)
        } else {
          expected_type.clone()
        };
        let matches = actual_type
          .as_ref()
          .compatible_with_bindings(expected_for_compat.as_ref(), &mut candidate);
        if matches {
          bindings = candidate;
        }
        matches
      } else {
        actual_type.as_ref().compatible_with_bindings(expected_type.as_ref(), &mut bindings)
      };
      // A definite contradiction cannot be accepted by the migration relation;
      // unresolved boundaries retain their existing ordinary-checking policy.
      if ((!resolved_assoc_from_never && input_proof.is_mismatch()) || !compatible)
        && !(!expected_type.contains_type_var()
          && !may_rebind_local(arg)
          && expression_is_proven_for(arg, expected_type, ctx.scope_types, false))
      {
        has_arg_mismatch = true;
        let diagnostic_expected = expected_type.substitute_type_vars_with_where_bounds(&bindings, ctx.where_bounds);
        ctx.emit_warning(idx + 1, diagnostic_expected.as_ref(), actual_type.as_ref(), &make_warning);
      } else {
        let bound_expected = expected_type.substitute_type_vars_with_where_bounds(&bindings, ctx.where_bounds);
        if has_known_member_mismatch(arg, &bound_expected, ctx.scope_types) {
          has_arg_mismatch = true;
          ctx.emit_warning(idx + 1, bound_expected.as_ref(), actual_type.as_ref(), &make_warning);
        }
      }
    } else {
      // An argument of unknown type cannot confirm a candidate.
      super::super::broad_type_evidence::record_argument(broad_slot_owner.as_ref(), idx, expected_type, &crate::calcit::DYNAMIC_TYPE);
    }
  }
  if !complete_arguments {
    // Slots filled by an unexpanded spread are unknown too.
    for (idx, expected_type) in ctx.expected_types.iter().enumerate().skip(ctx.args.len()) {
      super::super::broad_type_evidence::record_argument(broad_slot_owner.as_ref(), idx, expected_type, &crate::calcit::DYNAMIC_TYPE);
    }
  }

  if complete_arguments {
    check_generic_trait_bounds(&ctx, &bindings, Some(&proof), declared, has_arg_mismatch);
  }
}

/// An accepted argument whose join was open may still hold a literal member
/// that contradicts the contract, e.g. `{} (:a :x) (:b true)` for
/// `Map Tag (String | Tag)`: the join is `Map Tag Dynamic`, but `true` is known (#2589).
fn has_known_member_mismatch(arg: &Calcit, expected: &CalcitTypeAnnotation, scope: &ScopeTypes) -> bool {
  // Only literal containers carry member evidence that the join dropped. A
  // spread operand is a whole collection, not one member, so it is skipped.
  !expected.contains_type_var()
    && !matches!(arg, Calcit::List(items) if items.iter().any(|item| matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _))))
    && collection_literal_matches(arg, expected, |_, _| true).is_some()
    && expression_has_known_mismatch(arg, expected, scope)
}

/// Where a call compares or hashes an argument by value.
#[derive(Clone, Copy)]
pub(super) enum ValueIdentityRole {
  Equality,
  SetMember,
  MapKey,
}

/// Argument positions that a core call compares or hashes by value.
pub(super) fn proc_value_identity_positions(proc: &CalcitProc, arg_count: usize) -> Vec<(usize, ValueIdentityRole)> {
  use ValueIdentityRole::*;
  match proc {
    CalcitProc::NativeEquals => (0..arg_count).map(|idx| (idx, Equality)).collect(),
    CalcitProc::Set => (0..arg_count).map(|idx| (idx, SetMember)).collect(),
    CalcitProc::NativeInclude | CalcitProc::NativeExclude | CalcitProc::NativeSetIncludes => vec![(1, SetMember)],
    CalcitProc::NativeMap => (0..arg_count).step_by(2).map(|idx| (idx, MapKey)).collect(),
    CalcitProc::NativeMapAssoc => (1..arg_count).step_by(2).map(|idx| (idx, MapKey)).collect(),
    CalcitProc::NativeMapDissoc => (1..arg_count).map(|idx| (idx, MapKey)).collect(),
    CalcitProc::NativeMapGet | CalcitProc::NativeMapContains => vec![(1, MapKey)],
    _ => vec![],
  }
}

/// Reject value equality and hashing on values statically proven to be
/// external-object host handles. Dynamic, `JsObject` and unresolved arguments
/// stay open.
pub(super) fn check_host_value_identity(
  head_name: &str,
  args: &CalcitList,
  positions: &[(usize, ValueIdentityRole)],
  scope_types: &ScopeTypes,
  call: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let CallTypeCheckInfo { file_ns, def_name, .. } = *call;
  for &(idx, role) in positions {
    let Some(arg) = args.get(idx) else { continue };
    let Some(actual_type) = resolve_type_value(arg, scope_types) else {
      continue;
    };
    if !super::super::is_host_value_type(actual_type.as_ref()) {
      continue;
    }
    let position = match role {
      ValueIdentityRole::Equality => format!("compares arg {} by value", idx + 1),
      ValueIdentityRole::SetMember => format!("hashes arg {} as a Set member", idx + 1),
      ValueIdentityRole::MapKey => format!("hashes arg {} as a Map key", idx + 1),
    };
    let warning_location = super::super::preferred_argument_diagnostic_location(arg, file_ns, call.call_location.clone());
    gen_check_warning_code_at(
      format!(
        "[Error] `{head_name}` {position}, but `{}` is a host value with no value equality or hash; compare host references with `identical?` or decode the host value into Calcit data first, at {file_ns}/{def_name}",
        diagnostic_type_string(actual_type.as_ref()),
      ),
      "E_FN_ARG_TYPE_MISMATCH",
      file_ns,
      warning_location,
      check_warnings,
    );
  }
}

/// Returns `true` when `ty` is statically known to be function-valued (or a
/// container/wrapper directly holding a function), which has no structural
/// `Eq`/`Hash` implementation and cannot serve as a `Map` key or `Set` element.
pub(in super::super::super) fn is_non_hashable_function_type(ty: &CalcitTypeAnnotation) -> bool {
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&Arc::new(ty.clone()));
  match expanded.as_ref() {
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Macro(_) => true,
    CalcitTypeAnnotation::TypeRef(name, args) => {
      let stripped = name.trim_start_matches('\'').trim_start_matches(':');
      if matches!(stripped, "AnyFn" | "calcit.core/AnyFn" | "Fn" | "calcit.core/Fn") {
        return true;
      }
      if matches!(stripped, "Option" | "calcit.core/Option" | "Result" | "calcit.core/Result") {
        return args.iter().any(|arg| is_non_hashable_function_type(arg.as_ref()));
      }
      false
    }
    CalcitTypeAnnotation::Enum(def, args)
      if matches!(
        def.definition_ref().map(|r| r.as_ref()),
        Some("calcit.core/Option" | "calcit.core/Result")
      ) =>
    {
      args.iter().any(|arg| is_non_hashable_function_type(arg.as_ref()))
    }
    CalcitTypeAnnotation::List(inner) | CalcitTypeAnnotation::Set(inner) | CalcitTypeAnnotation::Variadic(inner) => {
      is_non_hashable_function_type(inner.as_ref())
    }
    CalcitTypeAnnotation::Map(k, v) => is_non_hashable_function_type(k.as_ref()) || is_non_hashable_function_type(v.as_ref()),
    CalcitTypeAnnotation::Tuple(items) => items.iter().any(|item| is_non_hashable_function_type(item.as_ref())),
    _ => false,
  }
}

/// Reject function-valued (`Fn` / `AnyFn`) arguments in `Map` key and `Set`
/// element positions statically during preprocessing so they never reach late
/// WASM lowering or rely on backend-divergent closure identity hashing.
pub(super) fn check_hashable_collection_keys(
  head_name: &str,
  args: &CalcitList,
  positions: &[(usize, ValueIdentityRole)],
  scope_types: &ScopeTypes,
  call: &CallTypeCheckInfo<'_>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let CallTypeCheckInfo { file_ns, def_name, .. } = *call;
  if super::super::is_core_or_replay_ns(file_ns) {
    return;
  }
  for &(idx, role) in positions {
    if matches!(role, ValueIdentityRole::Equality) {
      continue;
    }
    let Some(arg) = args.get(idx) else { continue };
    let Some(actual_type) = resolve_type_value(arg, scope_types) else {
      continue;
    };
    if !is_non_hashable_function_type(actual_type.as_ref()) {
      continue;
    }
    let position = match role {
      ValueIdentityRole::SetMember => format!("hashes arg {} as a Set element", idx + 1),
      ValueIdentityRole::MapKey => format!("hashes arg {} as a Map key", idx + 1),
      ValueIdentityRole::Equality => unreachable!("Equality skipped above"),
    };
    let warning_location = super::super::preferred_argument_diagnostic_location(arg, file_ns, call.call_location.clone());
    gen_check_warning_code_at(
      format!(
        "[Error] `{head_name}` {position}, but `{}` is function-valued and does not implement structural `Eq`/`Hash`; use a hashable key (e.g. `Tag`, `String`, `Number`, or nominal `Struct`/`Enum`) instead, at {file_ns}/{def_name}",
        diagnostic_type_string(actual_type.as_ref()),
      ),
      "E_FN_ARG_TYPE_MISMATCH",
      file_ns,
      warning_location,
      check_warnings,
    );
  }
}

pub(super) fn receiver_collection_value_identity_positions(
  op_name: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Vec<(usize, ValueIdentityRole)> {
  use ValueIdentityRole::*;
  let Some(receiver) = args.first() else {
    return vec![];
  };
  let Some(receiver_ty) = resolve_type_value(receiver, scope_types) else {
    return vec![];
  };
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(&receiver_ty);
  match expanded.as_ref() {
    CalcitTypeAnnotation::Map(_, _) => match op_name {
      "assoc" => (1..args.len()).step_by(2).map(|idx| (idx, MapKey)).collect(),
      "dissoc" => (1..args.len()).map(|idx| (idx, MapKey)).collect(),
      "get" | "contains?" if args.len() >= 2 => vec![(1, MapKey)],
      _ => vec![],
    },
    CalcitTypeAnnotation::Set(_) => match op_name {
      "include" | "exclude" | "includes?" => (1..args.len()).map(|idx| (idx, SetMember)).collect(),
      _ => vec![],
    },
    _ => vec![],
  }
}
