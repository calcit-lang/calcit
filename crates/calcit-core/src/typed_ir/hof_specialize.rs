//! Higher-order callback specialization, fold empty-seed convergence, and local callable inlining.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  CALCIT_INTERNAL_NS, CORE_NS, Calcit, CalcitFnTypeAnnotation, CalcitImport, CalcitList, CalcitProc, CalcitSyntax,
  CalcitTypeAnnotation, DYNAMIC_TYPE, MethodKind,
};
use crate::program;

use super::ast::{TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedMatchPattern, TypedParam};
use super::audit::is_dynamic_expr_type;
use super::call_inference::{
  collect_free_type_var_names, extract_literal_tag_expr, extract_option_inner_type, extract_result_inner_types,
  homogeneous_enum_payload_slot_type, infer_proc_return_type, instantiate_fn_signature_return,
};
use super::lower_call::find_assert_type_for_local;
use super::lower_expr::lower_expr;
use super::lower_nominal::{
  coerce_expr_to_expected_type, coerce_non_tail_statements_to_unit, collect_type_var_bindings, infer_homogeneous_type,
  resolve_enum_def_from_type, resolve_struct_field_by_name,
};
use super::lower_program::{
  expr_has_direct_await, extract_embedded_hint_fn_schema, extract_tag_from_calcit, fn_type_from_typed_fn, fn_type_from_typed_fn_full,
  is_hint_fn_form, lower_runtime_fn,
};
use super::{
  CURRENT_LOWERING_GENERICS, SPECULATIVE_INLINE_STATE, current_lowering_generics, normalize_lexical_type_vars,
  qualify_schema_type_refs_in_ns,
};

pub(super) fn lookup_synthesized_impl_method_name<'a>(ns: &str, def: &str, compiled: &'a program::CompiledProgram) -> Option<&'a str> {
  compiled
    .get(ns)
    .and_then(|file| file.defs.get(def))
    .and_then(|entry| entry.synthesized_impl.as_ref())
    .map(|meta| meta.method_name.as_ref())
}

pub(super) fn is_empty_container_expr(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::SetLiteral { elements, .. } => elements.is_empty(),
    TypedExprKind::MapLiteral { entries, .. } => entries.is_empty(),
    _ => false,
  }
}

pub(super) fn type_has_empty_never_slot(ty: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  let empty = |inner: &Arc<T>| matches!(inner.as_ref(), T::Never) || type_has_empty_never_slot(inner);
  match ty {
    T::List(member) | T::Set(member) => empty(member),
    T::Map(key, value) => empty(key) || empty(value),
    T::Enum(_, args) | T::TypeRef(_, args) if ty.resolve_to_enum().is_some() => args.iter().any(empty),
    _ => false,
  }
}

/// Converge an empty container accumulator (`[]`, `{}`, `#{}`, `Option :none`)
/// in a fold call to the closed accumulator type returned by its callback, and
/// coerce the seed expression so downstream codegen sees the closed container.
fn converge_fold_empty_seed(
  seed: &mut TypedExpr,
  callback_expr: &TypedExpr,
  elem_tys: &[Arc<CalcitTypeAnnotation>],
) -> Arc<CalcitTypeAnnotation> {
  if !is_empty_container_expr(seed) && !type_has_empty_never_slot(&seed.ty) {
    return seed.ty.clone();
  }
  let Some(callback) = callback_expr.ty.resolve_to_fn() else {
    return seed.ty.clone();
  };
  let mut witness_args = Vec::with_capacity(1 + elem_tys.len());
  witness_args.push(TypedExpr {
    ty: seed.ty.clone(),
    kind: TypedExprKind::Literal(TypedLiteral::Unit),
    location: None,
  });
  for elem_ty in elem_tys {
    witness_args.push(TypedExpr {
      ty: elem_ty.clone(),
      kind: TypedExprKind::Literal(TypedLiteral::Unit),
      location: None,
    });
  }
  let result = instantiate_fn_signature_return(&callback, &witness_args);
  let same_empty_container = match (&seed.kind, CalcitTypeAnnotation::expand_schema_alias(&result).as_ref()) {
    (TypedExprKind::ListLiteral { elements, .. }, CalcitTypeAnnotation::List(_)) => elements.is_empty(),
    (TypedExprKind::SetLiteral { elements, .. }, CalcitTypeAnnotation::Set(_)) => elements.is_empty(),
    (TypedExprKind::MapLiteral { entries, .. }, CalcitTypeAnnotation::Map(_, _)) => entries.is_empty(),
    _ => false,
  };
  if !is_dynamic_expr_type(&result)
    && !result.contains_type_var()
    && !type_has_empty_never_slot(&result)
    && (same_empty_container || seed.ty.as_ref().is_proven_for(result.as_ref()))
  {
    coerce_expr_to_expected_type(seed, &result);
    return result;
  }
  seed.ty.clone()
}

pub(super) fn specialize_proc_hof_callbacks(
  proc: CalcitProc,
  raw_args: &[&Calcit],
  args: &mut [TypedExpr],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  use CalcitProc::*;
  match proc {
    NativeListSort | Sort if args.len() == 2 => {
      if let CalcitTypeAnnotation::List(elem) = CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref() {
        specialize_callback_expr_arg(raw_args[1], &mut args[1], &[elem.clone(), elem.clone()], None, scope, compiled);
      }
    }
    NativeListFoldl | Foldl if args.len() == 3 => match CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref() {
      CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => {
        let elem = elem.clone();
        let (seed_slice, cb_slice) = args.split_at_mut(2);
        let acc = converge_fold_empty_seed(&mut seed_slice[1], &cb_slice[0], std::slice::from_ref(&elem));
        specialize_callback_expr_arg(raw_args[2], &mut args[2], &[acc.clone(), elem], Some(&acc), scope, compiled);
      }
      CalcitTypeAnnotation::Map(k, v) => {
        let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
        let (seed_slice, cb_slice) = args.split_at_mut(2);
        let acc = converge_fold_empty_seed(&mut seed_slice[1], &cb_slice[0], std::slice::from_ref(&pair));
        specialize_callback_expr_arg(raw_args[2], &mut args[2], &[acc.clone(), pair], Some(&acc), scope, compiled);
      }
      _ => {}
    },
    NativeMapFoldKv if args.len() == 3 => {
      if let CalcitTypeAnnotation::Map(k, v) = CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref() {
        let (k, v) = (k.clone(), v.clone());
        let (seed_slice, cb_slice) = args.split_at_mut(2);
        let acc = converge_fold_empty_seed(&mut seed_slice[1], &cb_slice[0], &[k.clone(), v.clone()]);
        specialize_callback_expr_arg(raw_args[2], &mut args[2], &[acc.clone(), k, v], Some(&acc), scope, compiled);
      }
    }
    NativeListFoldlShortcut if args.len() == 4 => {
      let acc = infer_homogeneous_type([&args[1].ty, &args[2].ty].into_iter());
      match CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref() {
        CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => {
          specialize_callback_expr_arg(raw_args[3], &mut args[3], &[acc, elem.clone()], None, scope, compiled);
        }
        CalcitTypeAnnotation::Map(k, v) => {
          let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
          specialize_callback_expr_arg(raw_args[3], &mut args[3], &[acc, pair], None, scope, compiled);
        }
        _ => {}
      }
    }
    _ => {}
  }
}

pub(super) fn specialize_import_hof_callbacks(
  import: &CalcitImport,
  callee_ty: &Arc<CalcitTypeAnnotation>,
  raw_args: &[&Calcit],
  args: &mut [TypedExpr],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  if import.ns.as_ref() == CORE_NS && !args.is_empty() {
    let first_expanded = CalcitTypeAnnotation::expand_schema_alias(&args[0].ty);
    match (import.def.as_ref(), args.len()) {
      (
        "filter" | "&list:filter" | "map" | "&list:map" | "any?" | "every?" | "find" | "find-index" | "each" | "group-by"
        | "filter-map",
        2,
      ) => match first_expanded.as_ref() {
        CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], std::slice::from_ref(elem), None, scope, compiled);
        }
        CalcitTypeAnnotation::Map(k, v) => {
          let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[pair], None, scope, compiled);
        }
        _ => {}
      },
      ("&set:filter" | "&set:map", 2) => {
        if let CalcitTypeAnnotation::Set(elem) = first_expanded.as_ref() {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], std::slice::from_ref(elem), None, scope, compiled);
        }
      }
      ("map-indexed", 2) => {
        if let CalcitTypeAnnotation::List(elem) = first_expanded.as_ref() {
          specialize_callback_expr_arg(
            raw_args[1],
            &mut args[1],
            &[Arc::new(CalcitTypeAnnotation::Number), elem.clone()],
            None,
            scope,
            compiled,
          );
        }
      }
      ("&map:map-list" | "map-list" | "&map:map", 2) => {
        if let CalcitTypeAnnotation::Map(k, v) = first_expanded.as_ref() {
          let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[pair], None, scope, compiled);
        }
      }
      ("&fn:map", 2) => {
        if let Some(g_sig) = args[1].ty.resolve_to_fn() {
          specialize_fn_map_left_callback(raw_args[0], &mut args[0], &g_sig, None, scope, compiled);
        }
      }
      ("&list:filter-pair" | "&list:map-pair", 2) => {
        if let CalcitTypeAnnotation::List(elem) = first_expanded.as_ref() {
          match CalcitTypeAnnotation::expand_schema_alias(elem).as_ref() {
            CalcitTypeAnnotation::Tuple(slots) if slots.len() == 2 => {
              specialize_callback_expr_arg(
                raw_args[1],
                &mut args[1],
                &[slots[0].clone(), slots[1].clone()],
                None,
                scope,
                compiled,
              );
            }
            CalcitTypeAnnotation::List(inner) => {
              specialize_callback_expr_arg(raw_args[1], &mut args[1], &[inner.clone(), inner.clone()], None, scope, compiled);
            }
            CalcitTypeAnnotation::Never => {
              let unit = Arc::new(CalcitTypeAnnotation::Unit);
              specialize_callback_expr_arg(raw_args[1], &mut args[1], &[unit.clone(), unit], None, scope, compiled);
            }
            _ => {}
          }
        }
      }
      ("map-list-kv" | "filter-map-kv", 2) => {
        if let CalcitTypeAnnotation::Map(k, v) = first_expanded.as_ref() {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[k.clone(), v.clone()], None, scope, compiled);
        }
      }
      ("sort" | "&list:sort", 2) => {
        if let CalcitTypeAnnotation::List(elem) = first_expanded.as_ref() {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[elem.clone(), elem.clone()], None, scope, compiled);
        }
      }
      ("fold" | "foldl" | "reduce" | "&list:foldl", 3) => match first_expanded.as_ref() {
        CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => {
          let elem = elem.clone();
          let (seed_slice, cb_slice) = args.split_at_mut(2);
          let acc = converge_fold_empty_seed(&mut seed_slice[1], &cb_slice[0], std::slice::from_ref(&elem));
          specialize_callback_expr_arg(raw_args[2], &mut args[2], &[acc.clone(), elem], Some(&acc), scope, compiled);
        }
        CalcitTypeAnnotation::Map(k, v) => {
          let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
          let (seed_slice, cb_slice) = args.split_at_mut(2);
          let acc = converge_fold_empty_seed(&mut seed_slice[1], &cb_slice[0], std::slice::from_ref(&pair));
          specialize_callback_expr_arg(raw_args[2], &mut args[2], &[acc.clone(), pair], Some(&acc), scope, compiled);
        }
        _ => {}
      },
      ("update", 3) => match first_expanded.as_ref() {
        CalcitTypeAnnotation::List(elem) => {
          specialize_callback_expr_arg(raw_args[2], &mut args[2], std::slice::from_ref(elem), Some(elem), scope, compiled);
        }
        CalcitTypeAnnotation::Map(_, val) => {
          specialize_callback_expr_arg(raw_args[2], &mut args[2], std::slice::from_ref(val), Some(val), scope, compiled);
        }
        _ => {
          if let Some((_, field_ty)) =
            extract_literal_tag_expr(&args[1]).and_then(|tag| resolve_struct_field_by_name(&first_expanded, tag.ref_str()))
          {
            specialize_callback_expr_arg(
              raw_args[2],
              &mut args[2],
              std::slice::from_ref(&field_ty),
              Some(&field_ty),
              scope,
              compiled,
            );
          } else if first_expanded.resolve_to_struct().is_some() && extract_literal_tag_expr(&args[1]).is_some() {
            let dead_param = Arc::new(CalcitTypeAnnotation::Unit);
            specialize_callback_expr_arg(
              raw_args[2],
              &mut args[2],
              std::slice::from_ref(&dead_param),
              Some(&dead_param),
              scope,
              compiled,
            );
          } else if let Some(enum_def) = resolve_enum_def_from_type(&first_expanded) {
            if let TypedExprKind::Literal(TypedLiteral::Number(n)) = args[1].kind
              && n >= 1.0
              && n.fract() == 0.0
              && let Some(slot_ty) = homogeneous_enum_payload_slot_type(&first_expanded, &enum_def, (n as usize) - 1)
            {
              specialize_callback_expr_arg(
                raw_args[2],
                &mut args[2],
                std::slice::from_ref(&slot_ty),
                Some(&slot_ty),
                scope,
                compiled,
              );
            } else if enum_def.variants().len() == 1 {
              let payloads = enum_def.variants()[0].payload_types();
              let hom = infer_homogeneous_type(payloads.iter());
              if !is_dynamic_expr_type(&hom) && !matches!(hom.as_ref(), CalcitTypeAnnotation::Never) {
                specialize_callback_expr_arg(raw_args[2], &mut args[2], std::slice::from_ref(&hom), Some(&hom), scope, compiled);
              }
            }
          }
        }
      },
      ("swap!", n) if n >= 2 => {
        if let CalcitTypeAnnotation::Ref(inner, _) = first_expanded.as_ref() {
          let mut cb_params = Vec::with_capacity(args.len() - 1);
          cb_params.push(inner.clone());
          for extra in args.iter().skip(2) {
            cb_params.push(extra.ty.clone());
          }
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &cb_params, Some(inner), scope, compiled);
        }
      }
      ("option:map" | "option:and-then" | "option:filter", 2) => {
        if let Some(inner) = extract_option_inner_type(&args[0].ty).or_else(|| extract_option_inner_type(&first_expanded)) {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[inner], None, scope, compiled);
        }
      }
      ("option:fold", 3) => {
        if let Some(inner) = extract_option_inner_type(&args[0].ty).or_else(|| extract_option_inner_type(&first_expanded)) {
          let out = args[1].ty.resolve_to_fn().map(|sig| sig.return_type.clone());
          specialize_callback_expr_arg(raw_args[2], &mut args[2], &[inner], out.as_ref(), scope, compiled);
        }
      }
      ("result:map" | "result:and-then", 2) => {
        if let Some((ok_ty, _)) = extract_result_inner_types(&args[0].ty).or_else(|| extract_result_inner_types(&first_expanded)) {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[ok_ty], None, scope, compiled);
        }
      }
      ("result:map-err" | "result:unwrap-or-else", 2) => {
        if let Some((_, err_ty)) = extract_result_inner_types(&args[0].ty).or_else(|| extract_result_inner_types(&first_expanded)) {
          specialize_callback_expr_arg(raw_args[1], &mut args[1], &[err_ty], None, scope, compiled);
        }
      }
      ("&list:apply", 2) => {
        if let CalcitTypeAnnotation::List(elem) = first_expanded.as_ref() {
          specialize_callback_list_arg(raw_args[1], &mut args[1], std::slice::from_ref(elem), scope, compiled);
        }
      }
      ("&list:foldl-shortcut", 4) => {
        let acc = infer_homogeneous_type([&args[1].ty, &args[2].ty].into_iter());
        match first_expanded.as_ref() {
          CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => {
            specialize_callback_expr_arg(raw_args[3], &mut args[3], &[acc, elem.clone()], None, scope, compiled);
          }
          CalcitTypeAnnotation::Map(k, v) => {
            let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
            specialize_callback_expr_arg(raw_args[3], &mut args[3], &[acc, pair], None, scope, compiled);
          }
          _ => {}
        }
      }
      ("apply", 2) => {
        if let Some(fn_sig) = args[0].ty.resolve_to_fn()
          && fn_sig.rest_type.is_none()
          && fn_sig.arg_types.iter().all(|t| !is_dynamic_expr_type(t) && !t.contains_type_var())
        {
          let tuple_ty = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(fn_sig.arg_types.clone())));
          coerce_expr_to_expected_type(&mut args[1], &tuple_ty);
        }
      }
      _ => {}
    }
  }
  if let Some(fn_sig) = callee_ty.resolve_to_fn() {
    specialize_fn_sig_callbacks(&fn_sig, raw_args, args, scope, compiled);
  }
}
fn expr_references_local(expr: &TypedExpr, sym: &str, idx: u16) -> bool {
  match &expr.kind {
    TypedExprKind::Local { sym: s, idx: i } => s.as_ref() == sym && *i == idx,
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Lambda(f) => {
      if f.params.iter().any(|p| p.sym.as_ref() == sym && p.idx == idx)
        || f.rest_param.as_ref().is_some_and(|p| p.sym.as_ref() == sym && p.idx == idx)
      {
        return false;
      }
      f.body.iter().any(|b| expr_references_local(b, sym, idx))
    }
    TypedExprKind::Let { binding, init, body } => {
      expr_references_local(init, sym, idx)
        || (!(binding.sym.as_ref() == sym && binding.idx == idx) && body.iter().any(|b| expr_references_local(b, sym, idx)))
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_references_local(cond, sym, idx)
        || expr_references_local(then_branch, sym, idx)
        || expr_references_local(else_branch, sym, idx)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().any(|x| expr_references_local(x, sym, idx)),
    TypedExprKind::CallDynamic { callee, args }
    | TypedExprKind::CallMethod {
      receiver: callee, args, ..
    } => expr_references_local(callee, sym, idx) || args.iter().any(|x| expr_references_local(x, sym, idx)),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_references_local(trait_ref, sym, idx)
        || expr_references_local(receiver, sym, idx)
        || args.iter().any(|x| expr_references_local(x, sym, idx))
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_references_local(v, sym, idx)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_references_local(target, sym, idx),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_references_local(target, sym, idx) || updates.iter().any(|u| expr_references_local(&u.value, sym, idx))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_references_local(scrutinee, sym, idx)
        || arms.iter().any(|arm| {
          let shadowed = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.sym.as_ref() == sym && b.idx == idx),
            TypedMatchPattern::Wildcard => false,
          };
          !shadowed && expr_references_local(&arm.body, sym, idx)
        })
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_references_local(k, sym, idx) || expr_references_local(v, sym, idx)),
    TypedExprKind::ResetRef { target, value } => expr_references_local(target, sym, idx) || expr_references_local(value, sym, idx),
    TypedExprKind::JsHostBoundary(op) => {
      let mut found = false;
      op.for_each_child(|c| found = found || expr_references_local(c, sym, idx));
      found
    }
  }
}

pub(super) fn compose_fn_map_signature(f_sig: &CalcitFnTypeAnnotation, g_sig: &CalcitFnTypeAnnotation) -> Arc<CalcitTypeAnnotation> {
  let mut f_rename: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for g in f_sig.generics.iter() {
    let bare = crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'');
    let fresh = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("__fmap_{bare}"))));
    f_rename.insert(g.clone(), fresh.clone());
    f_rename.insert(Arc::from(bare), fresh.clone());
    f_rename.insert(Arc::from(format!("'{bare}")), fresh);
  }
  let f_param0 = f_sig
    .arg_types
    .first()
    .or(f_sig.rest_type.as_ref())
    .map(|t| t.substitute_type_vars(&f_rename));
  let f_ret = f_sig.return_type.substitute_type_vars(&f_rename);
  let mut left_bindings = HashMap::new();
  let mut right_bindings = HashMap::new();
  if let Some(p0) = &f_param0 {
    collect_type_var_bindings(p0, &g_sig.return_type, &mut left_bindings);
    left_bindings.retain(|name, _| {
      f_rename
        .values()
        .any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::TypeVar(owned) if owned.as_ref() == name.trim_start_matches('\'')))
    });
    if !g_sig.generics.is_empty() {
      let required_output = p0.substitute_type_vars(&left_bindings);
      collect_type_var_bindings(&g_sig.return_type, &required_output, &mut right_bindings);
      right_bindings.retain(|name, _| {
        let bare = crate::calcit::type_annotation::source_type_variable(name).trim_start_matches('\'');
        g_sig
          .generics
          .iter()
          .any(|g| crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'') == bare)
      });
    }
  }
  let mut out_sig = g_sig.clone();
  out_sig.arg_types = out_sig.arg_types.iter().map(|t| t.substitute_type_vars(&right_bindings)).collect();
  out_sig.rest_type = out_sig.rest_type.as_ref().map(|t| t.substitute_type_vars(&right_bindings));
  let mapped_return = f_ret.substitute_type_vars(&left_bindings);
  out_sig.return_type = normalize_lexical_type_vars(&mapped_return);
  let mut free = HashSet::new();
  for a in &out_sig.arg_types {
    collect_free_type_var_names(a, &mut free);
  }
  if let Some(r) = &out_sig.rest_type {
    collect_free_type_var_names(r, &mut free);
  }
  collect_free_type_var_names(&out_sig.return_type, &mut free);
  let enclosing = current_lowering_generics();
  let kept_generics: Vec<Arc<str>> = out_sig
    .generics
    .iter()
    .filter(|g| {
      let bare = crate::calcit::type_annotation::source_type_variable(g).trim_start_matches('\'');
      free.contains(bare) && !enclosing.iter().any(|eg| eg.as_ref() == bare)
    })
    .cloned()
    .collect();
  out_sig.generics = Arc::new(kept_generics);
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(out_sig)))
}

pub(super) fn extend_branch_join_member_forms(ty: &CalcitTypeAnnotation, out: &mut Vec<Calcit>) {
  if matches!(ty, CalcitTypeAnnotation::Never) {
    return;
  }
  if let CalcitTypeAnnotation::Custom(c) = ty
    && let Calcit::UnionDef(u) = c.as_ref()
  {
    let decl_ns = u.definition_ref().and_then(|r| r.rsplit_once('/').map(|(n, _)| n));
    for member in u.members() {
      let qualified = if let Some(ns) = decl_ns {
        qualify_schema_type_refs_in_ns(&member, ns)
      } else {
        member
      };
      extend_branch_join_member_forms(&qualified, out);
    }
    return;
  }
  let form = branch_join_member_to_calcit(ty);
  if !out.contains(&form) {
    out.push(form);
  }
}

pub(super) fn branch_join_member_to_calcit(ty: &CalcitTypeAnnotation) -> Calcit {
  let sym_info = || {
    Arc::new(crate::calcit::CalcitSymbolInfo {
      at_ns: Arc::from(CORE_NS),
      at_def: Arc::from("type-annotation"),
    })
  };
  let app = |head: &str, args: &[Calcit]| -> Calcit {
    let mut items = Vec::with_capacity(args.len() + 2);
    items.push(Calcit::Symbol {
      sym: Arc::from("::"),
      info: sym_info(),
      location: None,
    });
    items.push(Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
      Calcit::Symbol {
        sym: Arc::from(head),
        info: sym_info(),
        location: None,
      },
    ]))));
    items.extend_from_slice(args);
    Calcit::List(Arc::new(CalcitList::from(items.as_slice())))
  };
  let quoted = |name: &str| -> Calcit {
    Calcit::List(Arc::new(CalcitList::from(&[
      Calcit::Syntax(CalcitSyntax::Quote, Arc::from(CORE_NS)),
      Calcit::Symbol {
        sym: Arc::from(name),
        info: sym_info(),
        location: None,
      },
    ])))
  };
  match ty {
    CalcitTypeAnnotation::List(inner) => app("List", &[branch_join_member_to_calcit(inner)]),
    CalcitTypeAnnotation::Set(inner) => app("Set", &[branch_join_member_to_calcit(inner)]),
    CalcitTypeAnnotation::Map(k, v) => app("Map", &[branch_join_member_to_calcit(k), branch_join_member_to_calcit(v)]),
    CalcitTypeAnnotation::Tuple(xs) => {
      let args: Vec<Calcit> = xs.iter().map(|x| branch_join_member_to_calcit(x)).collect();
      app("Tuple", &args)
    }
    CalcitTypeAnnotation::Struct(s, args) if args.is_empty() => Calcit::StructDef(s.clone()),
    CalcitTypeAnnotation::Enum(e, args) if args.is_empty() => Calcit::EnumDef(e.clone()),
    CalcitTypeAnnotation::StructDef(_) => quoted("StructDef"),
    CalcitTypeAnnotation::EnumDef(_) => quoted("EnumDef"),
    CalcitTypeAnnotation::Trait(_) if ty.resolve_to_external_object_trait_with_ref().is_none() => quoted("Trait"),
    CalcitTypeAnnotation::Custom(c) => match c.as_ref() {
      Calcit::UnionDef(u) if u.name.ref_str() != "BranchJoin" => {
        if let Some(def_ref) = u.definition_ref() {
          quoted(def_ref)
        } else {
          let mut forms = Vec::new();
          extend_branch_join_member_forms(ty, &mut forms);
          Calcit::UnionDef(Arc::new(crate::calcit::CalcitUnionDef::new(EdnTag::new("BranchJoin"), forms)))
        }
      }
      Calcit::Impl(_) => quoted("Impl"),
      Calcit::Tag(t) => match t.ref_str() {
        "struct-def" => quoted("StructDef"),
        "enum-def" => quoted("EnumDef"),
        "union-def" => quoted("UnionDef"),
        "trait" => quoted("Trait"),
        "impl" => quoted("Impl"),
        _ => ty.to_calcit(),
      },
      _ => ty.to_calcit(),
    },
    CalcitTypeAnnotation::Struct(s, args) if !args.is_empty() => {
      let mapped: Vec<Calcit> = args.iter().map(|a| branch_join_member_to_calcit(a)).collect();
      if let Some(def_ref) = &s.definition_ref {
        app(def_ref, &mapped)
      } else {
        ty.to_calcit()
      }
    }
    CalcitTypeAnnotation::Enum(e, args) if !args.is_empty() => {
      let mapped: Vec<Calcit> = args.iter().map(|a| branch_join_member_to_calcit(a)).collect();
      if let Some(def_ref) = e.definition_ref() {
        app(def_ref, &mapped)
      } else {
        ty.to_calcit()
      }
    }
    CalcitTypeAnnotation::TypeRef(name, args) if !args.is_empty() => {
      let mapped: Vec<Calcit> = args.iter().map(|a| branch_join_member_to_calcit(a)).collect();
      app(name.trim_start_matches('\''), &mapped)
    }
    _ => ty.to_calcit(),
  }
}

pub(super) fn sanitize_unconstrained_lambda_params(lambda: &mut TypedFn) {
  for param in &mut lambda.params {
    if matches!(param.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
      && !lambda.body.iter().any(|b| expr_references_local(b, param.sym.as_ref(), param.idx))
    {
      param.ty = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("__unused_{}", param.idx))));
    }
  }
  if lambda.rest_param.is_none()
    && lambda.body.len() == 1
    && matches!(lambda.return_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
    && let TypedExprKind::Local { sym, idx } = &lambda.body[0].kind
    && let Some(pos) = lambda
      .params
      .iter()
      .position(|p| p.sym == *sym && p.idx == *idx && matches!(p.ty.as_ref(), CalcitTypeAnnotation::Dynamic))
  {
    let tv = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("__id_{idx}"))));
    lambda.params[pos].ty = tv.clone();
    lambda.body[0].ty = tv.clone();
    lambda.return_ty = tv;
  }
}

fn is_pure_inlineable_callable_init(raw_init: &Calcit, compiled: &program::CompiledProgram) -> bool {
  match raw_init {
    Calcit::Proc(_) | Calcit::Import(_) | Calcit::Fn { .. } => true,
    Calcit::List(xs) => match xs.first() {
      Some(Calcit::Syntax(CalcitSyntax::Defn, _)) => true,
      Some(Calcit::Import(imp))
        if imp.ns.as_ref() == CORE_NS && matches!(imp.def.as_ref(), "&fn:mappend" | "&fn:map") && xs.len() == 3 =>
      {
        is_pure_inlineable_callable_init(&xs[1], compiled) && is_pure_inlineable_callable_init(&xs[2], compiled)
      }
      Some(Calcit::Import(imp))
        if imp.ns.as_ref() == CALCIT_INTERNAL_NS
          && matches!(
            lookup_synthesized_impl_method_name(imp.ns.as_ref(), imp.def.as_ref(), compiled),
            Some("mappend" | "map")
          )
          && xs.len() == 3 =>
      {
        is_pure_inlineable_callable_init(&xs[1], compiled) && is_pure_inlineable_callable_init(&xs[2], compiled)
      }
      Some(Calcit::Proc(CalcitProc::NativeTraitCall))
        if xs.len() == 5
          && xs
            .get(2)
            .and_then(extract_tag_from_calcit)
            .is_some_and(|t| matches!(t.ref_str(), "mappend" | "map")) =>
      {
        is_pure_inlineable_callable_init(&xs[3], compiled) && is_pure_inlineable_callable_init(&xs[4], compiled)
      }
      Some(Calcit::Method(m, MethodKind::Invoke(_))) if matches!(m.as_ref(), "mappend" | "map") && xs.len() == 3 => {
        is_pure_inlineable_callable_init(&xs[1], compiled) && is_pure_inlineable_callable_init(&xs[2], compiled)
      }
      _ => false,
    },
    _ => false,
  }
}

fn collect_free_local_syms_in_calcit(expr: &Calcit, bound: &HashSet<Arc<str>>, out: &mut HashSet<Arc<str>>) {
  match expr {
    Calcit::Local(loc) => {
      if !bound.contains(&loc.sym) {
        out.insert(loc.sym.clone());
      }
    }
    Calcit::List(xs) => {
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) {
        return;
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
        && let Some(Calcit::List(pair)) = xs.get(1)
        && let (Some(Calcit::Local(b_loc)), Some(init)) = (pair.first(), pair.get(1))
      {
        collect_free_local_syms_in_calcit(init, bound, out);
        let mut inner = bound.clone();
        inner.insert(b_loc.sym.clone());
        for child in xs.iter().skip(2) {
          collect_free_local_syms_in_calcit(child, &inner, out);
        }
        return;
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) {
        let mut inner = bound.clone();
        if let Some(Calcit::List(ps)) = xs.get(2) {
          for p in ps.iter() {
            if let Calcit::Local(loc) = p {
              inner.insert(loc.sym.clone());
            }
          }
        }
        for child in xs.iter().skip(3) {
          collect_free_local_syms_in_calcit(child, &inner, out);
        }
        return;
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Match, _))) {
        if let Some(scrutinee) = xs.get(1) {
          collect_free_local_syms_in_calcit(scrutinee, bound, out);
        }
        let branches: Vec<&Calcit> = if matches!(xs.get(2), Some(Calcit::EnumDef(_))) {
          match xs.get(3) {
            Some(Calcit::List(table)) => table.iter().filter(|b| !matches!(b, Calcit::Nil)).collect(),
            _ => vec![],
          }
        } else {
          xs.iter().skip(2).collect()
        };
        for branch in branches {
          if let Calcit::List(pair) = branch
            && let (Some(pat), Some(body)) = (pair.first(), pair.get(1))
          {
            let mut inner = bound.clone();
            if let Calcit::List(ps) = pat {
              for p in ps.iter().skip(1) {
                if let Calcit::Local(loc) = p {
                  inner.insert(loc.sym.clone());
                }
              }
            }
            collect_free_local_syms_in_calcit(body, &inner, out);
          }
        }
        return;
      }
      for child in xs.iter() {
        collect_free_local_syms_in_calcit(child, bound, out);
      }
    }
    Calcit::Map(m) => {
      for (k, v) in m.iter() {
        collect_free_local_syms_in_calcit(k, bound, out);
        collect_free_local_syms_in_calcit(v, bound, out);
      }
    }
    Calcit::Set(s) => {
      for v in s.iter() {
        collect_free_local_syms_in_calcit(v, bound, out);
      }
    }
    _ => {}
  }
}

struct LocalSubstCtx<'a> {
  target_sym: &'a str,
  target_idx: u16,
  replacement: &'a Calcit,
  free_syms: &'a HashSet<Arc<str>>,
}

fn substitute_local_in_calcit(
  expr: &Calcit,
  ctx: &LocalSubstCtx<'_>,
  enclosing_bound: &HashSet<Arc<str>>,
  capture_conflict: &mut bool,
  count: &mut usize,
) -> Calcit {
  match expr {
    Calcit::Local(loc) if loc.sym.as_ref() == ctx.target_sym && loc.idx == ctx.target_idx => {
      if !ctx.free_syms.is_disjoint(enclosing_bound) {
        *capture_conflict = true;
      }
      *count += 1;
      ctx.replacement.clone()
    }
    Calcit::List(xs) => {
      let count_before = *count;
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) {
        return expr.clone();
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
        && let Some(Calcit::List(pair)) = xs.get(1)
        && let (Some(Calcit::Local(bound)), Some(init)) = (pair.first(), pair.get(1))
      {
        let new_init = substitute_local_in_calcit(init, ctx, enclosing_bound, capture_conflict, count);
        let mut out = Vec::with_capacity(xs.len());
        out.push(xs[0].clone());
        out.push(Calcit::from(vec![pair[0].clone(), new_init]));
        if bound.sym.as_ref() == ctx.target_sym {
          out.extend(xs.iter().skip(2).cloned());
        } else {
          let mut inner_bound = enclosing_bound.clone();
          inner_bound.insert(bound.sym.clone());
          out.extend(
            xs.iter()
              .skip(2)
              .map(|child| substitute_local_in_calcit(child, ctx, &inner_bound, capture_conflict, count)),
          );
        }
        return if *count == count_before { expr.clone() } else { Calcit::from(out) };
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) && xs.len() >= 3 {
        let mut inner_bound = enclosing_bound.clone();
        let mut shadowed = false;
        if let Calcit::List(ps) = &xs[2] {
          for item in ps.iter() {
            match item {
              Calcit::Local(loc) => {
                if loc.sym.as_ref() == ctx.target_sym {
                  shadowed = true;
                }
                inner_bound.insert(loc.sym.clone());
              }
              Calcit::Symbol { sym, .. } if sym.as_ref() == ctx.target_sym => {
                shadowed = true;
              }
              _ => {}
            }
          }
        }
        if shadowed {
          return expr.clone();
        }
        let mut out = Vec::with_capacity(xs.len());
        out.push(xs[0].clone());
        out.push(xs[1].clone());
        out.push(xs[2].clone());
        out.extend(
          xs.iter()
            .skip(3)
            .map(|child| substitute_local_in_calcit(child, ctx, &inner_bound, capture_conflict, count)),
        );
        return if *count == count_before { expr.clone() } else { Calcit::from(out) };
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Match, _)))
        && let Some(scrutinee) = xs.get(1)
      {
        let new_scrutinee = substitute_local_in_calcit(scrutinee, ctx, enclosing_bound, capture_conflict, count);
        let rewrite_branch = |branch: &Calcit, capture_conflict: &mut bool, count: &mut usize| -> Calcit {
          let Calcit::List(pair) = branch else {
            return branch.clone();
          };
          let (Some(pat), Some(body)) = (pair.first(), pair.get(1)) else {
            return branch.clone();
          };
          let mut inner_bound = enclosing_bound.clone();
          let mut shadowed = false;
          if let Calcit::List(ps) = pat {
            for item in ps.iter().skip(1) {
              match item {
                Calcit::Local(loc) => {
                  if loc.sym.as_ref() == ctx.target_sym {
                    shadowed = true;
                  }
                  inner_bound.insert(loc.sym.clone());
                }
                Calcit::Symbol { sym, .. } if sym.as_ref() == ctx.target_sym => {
                  shadowed = true;
                }
                _ => {}
              }
            }
          }
          if shadowed {
            return branch.clone();
          }
          let branch_before = *count;
          let new_body = substitute_local_in_calcit(body, ctx, &inner_bound, capture_conflict, count);
          if *count == branch_before {
            return branch.clone();
          }
          let mut new_pair = Vec::with_capacity(pair.len());
          new_pair.push(pat.clone());
          new_pair.push(new_body);
          new_pair.extend(pair.iter().skip(2).cloned());
          Calcit::from(new_pair)
        };
        if matches!(xs.get(2), Some(Calcit::EnumDef(_)))
          && let Some(Calcit::List(table)) = xs.get(3)
        {
          let new_table: Vec<Calcit> = table
            .iter()
            .map(|entry| {
              if matches!(entry, Calcit::Nil) {
                Calcit::Nil
              } else {
                rewrite_branch(entry, capture_conflict, count)
              }
            })
            .collect();
          if *count == count_before {
            return expr.clone();
          }
          let mut out = vec![xs[0].clone(), new_scrutinee, xs[2].clone(), Calcit::from(new_table)];
          out.extend(xs.iter().skip(4).cloned());
          return Calcit::from(out);
        }
        let mut out = Vec::with_capacity(xs.len());
        out.push(xs[0].clone());
        out.push(new_scrutinee);
        out.extend(xs.iter().skip(2).map(|branch| rewrite_branch(branch, capture_conflict, count)));
        return if *count == count_before { expr.clone() } else { Calcit::from(out) };
      }
      let mapped: Vec<Calcit> = xs
        .iter()
        .map(|child| substitute_local_in_calcit(child, ctx, enclosing_bound, capture_conflict, count))
        .collect();
      if *count == count_before {
        expr.clone()
      } else {
        Calcit::from(mapped)
      }
    }
    Calcit::Map(m) => {
      let count_before = *count;
      let mut out = rpds::HashTrieMap::new_sync();
      for (k, v) in m.iter() {
        out.insert_mut(
          substitute_local_in_calcit(k, ctx, enclosing_bound, capture_conflict, count),
          substitute_local_in_calcit(v, ctx, enclosing_bound, capture_conflict, count),
        );
      }
      if *count == count_before { expr.clone() } else { Calcit::Map(out) }
    }
    Calcit::Set(s) => {
      let count_before = *count;
      let mut out = rpds::HashTrieSet::new_sync();
      for v in s.iter() {
        out.insert_mut(substitute_local_in_calcit(v, ctx, enclosing_bound, capture_conflict, count));
      }
      if *count == count_before { expr.clone() } else { Calcit::Set(out) }
    }
    other => other.clone(),
  }
}

fn expr_tree_is_static(expr: &TypedExpr) -> bool {
  if is_dynamic_expr_type(&expr.ty) || matches!(expr.ty.as_ref(), CalcitTypeAnnotation::DynFn) {
    return false;
  }
  match &expr.kind {
    TypedExprKind::Opaque(_) => false,
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => true,
    TypedExprKind::Lambda(f) => {
      !f.params
        .iter()
        .any(|p| is_dynamic_expr_type(&p.ty) || matches!(p.ty.as_ref(), CalcitTypeAnnotation::DynFn))
        && !f.rest_param.as_ref().is_some_and(|p| is_dynamic_expr_type(&p.ty))
        && !is_dynamic_expr_type(&f.return_ty)
        && f.body.iter().all(expr_tree_is_static)
    }
    TypedExprKind::Let { binding, init, body } => {
      !is_dynamic_expr_type(&binding.ty) && expr_tree_is_static(init) && body.iter().all(expr_tree_is_static)
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_tree_is_static(cond) && expr_tree_is_static(then_branch) && expr_tree_is_static(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().all(expr_tree_is_static),
    TypedExprKind::CallDynamic { callee, args }
    | TypedExprKind::CallMethod {
      receiver: callee, args, ..
    } => expr_tree_is_static(callee) && args.iter().all(expr_tree_is_static),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => expr_tree_is_static(trait_ref) && expr_tree_is_static(receiver) && args.iter().all(expr_tree_is_static),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().all(|(_, v)| expr_tree_is_static(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_tree_is_static(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_tree_is_static(target) && updates.iter().all(|u| expr_tree_is_static(&u.value))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => expr_tree_is_static(scrutinee) && arms.iter().all(|a| expr_tree_is_static(&a.body)),
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().all(|(k, v)| expr_tree_is_static(k) && expr_tree_is_static(v)),
    TypedExprKind::ResetRef { target, value } => expr_tree_is_static(target) && expr_tree_is_static(value),
    TypedExprKind::JsHostBoundary(_) => true,
  }
}

fn scope_fingerprint(scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>) -> u64 {
  use std::hash::{Hash, Hasher};
  let mut entries: Vec<(&str, u16, String)> = scope
    .iter()
    .map(|((sym, idx), ty)| (sym.as_ref(), *idx, ty.to_brief_string()))
    .collect();
  entries.sort_unstable_by(|a, b| a.0.cmp(b.0).then(a.1.cmp(&b.1)));
  let mut hasher = std::collections::hash_map::DefaultHasher::new();
  for (sym, idx, ty_str) in entries {
    sym.hash(&mut hasher);
    idx.hash(&mut hasher);
    ty_str.hash(&mut hasher);
  }
  CURRENT_LOWERING_GENERICS.with(|slot| {
    for g in slot.borrow().iter() {
      g.hash(&mut hasher);
    }
  });
  hasher.finish()
}

pub(super) fn try_inline_polymorphic_let_callable(
  local: &crate::calcit::CalcitLocal,
  raw_init: &Calcit,
  let_items: &CalcitList,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) -> Option<TypedExpr> {
  if !is_pure_inlineable_callable_init(raw_init, compiled) {
    return None;
  }
  if let Calcit::List(fn_items) = raw_init
    && matches!(fn_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)))
    && fn_items.get(3).is_some_and(|first_body| match first_body {
      Calcit::List(xs) => {
        matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
          && !matches!(xs.call_kind(), crate::calcit::CalcitCallKind::GeneratedFnHint)
      }
      _ => false,
    })
  {
    return None;
  }
  if find_assert_type_for_local(&local.sym, local.idx, let_items.iter().skip(2)).is_some() {
    return None;
  }
  let mut free_syms = HashSet::new();
  collect_free_local_syms_in_calcit(raw_init, &HashSet::new(), &mut free_syms);
  let subst_ctx = LocalSubstCtx {
    target_sym: local.sym.as_ref(),
    target_idx: local.idx,
    replacement: raw_init,
    free_syms: &free_syms,
  };
  let empty_bound = HashSet::new();
  let mut capture_conflict = false;
  let mut count = 0usize;
  let substituted: Vec<Calcit> = let_items
    .iter()
    .skip(2)
    .map(|b| substitute_local_in_calcit(b, &subst_ctx, &empty_bound, &mut capture_conflict, &mut count))
    .collect();
  if capture_conflict || count == 0 || count > 16 {
    return None;
  }
  if !matches!(raw_init, Calcit::Proc(_) | Calcit::Import(_))
    && !let_items
      .iter()
      .skip(2)
      .all(|b| local_only_used_as_direct_callee(b, local.sym.as_ref(), local.idx))
  {
    return None;
  }
  let site_key = (let_items as *const CalcitList as usize, scope_fingerprint(scope));
  let can_attempt = SPECULATIVE_INLINE_STATE.with(|slot| {
    let mut state = slot.borrow_mut();
    if state.remaining_budget == 0 || state.rejected_sites.contains(&site_key) {
      return false;
    }
    // Preview lowering can recurse even when the eventual substitution is unnecessary.
    state.remaining_budget -= 1;
    true
  });
  if !can_attempt {
    return None;
  }
  let mut preview_scope = scope.clone();
  let preview_init = lower_expr(raw_init, &mut preview_scope, compiled);
  let local_ty = normalize_lexical_type_vars(&local.type_info);
  let needs_poly_inline = is_dynamic_expr_type(&preview_init.ty)
    || matches!(preview_init.ty.as_ref(), CalcitTypeAnnotation::DynFn)
    || is_dynamic_expr_type(&local_ty)
    || matches!(local_ty.as_ref(), CalcitTypeAnnotation::DynFn);
  if !needs_poly_inline {
    return None;
  }
  let mut sub_scope = scope.clone();
  let lowered_body: Vec<TypedExpr> = substituted.iter().map(|b| lower_expr(b, &mut sub_scope, compiled)).collect();
  if !lowered_body.iter().all(expr_tree_is_static) {
    SPECULATIVE_INLINE_STATE.with(|slot| {
      slot.borrow_mut().rejected_sites.insert(site_key);
    });
    return None;
  }
  let ty = lowered_body
    .last()
    .map(|e| e.ty.clone())
    .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Unit));
  Some(TypedExpr {
    ty,
    kind: TypedExprKind::Do(lowered_body),
    location: None,
  })
}

fn local_only_used_as_direct_callee(expr: &Calcit, target_sym: &str, target_idx: u16) -> bool {
  match expr {
    Calcit::Local(loc) => !(loc.sym.as_ref() == target_sym && loc.idx == target_idx),
    Calcit::List(xs) => {
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) {
        return true;
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
        && let Some(Calcit::List(pair)) = xs.get(1)
        && let (Some(Calcit::Local(bound)), Some(init)) = (pair.first(), pair.get(1))
      {
        if !local_only_used_as_direct_callee(init, target_sym, target_idx) {
          return false;
        }
        if bound.sym.as_ref() == target_sym && bound.idx == target_idx {
          return true;
        }
        return xs
          .iter()
          .skip(2)
          .all(|child| local_only_used_as_direct_callee(child, target_sym, target_idx));
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) {
        let shadowed = xs.get(2).is_some_and(|p| match p {
          Calcit::List(ps) => ps
            .iter()
            .any(|item| matches!(item, Calcit::Local(loc) if loc.sym.as_ref() == target_sym && loc.idx == target_idx)),
          _ => false,
        });
        if shadowed {
          return true;
        }
        return xs
          .iter()
          .skip(3)
          .all(|child| local_only_used_as_direct_callee(child, target_sym, target_idx));
      }
      if matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::Match, _))) {
        let Some(scrutinee) = xs.get(1) else {
          return true;
        };
        if !local_only_used_as_direct_callee(scrutinee, target_sym, target_idx) {
          return false;
        }
        let branches: Vec<&Calcit> = if matches!(xs.get(2), Some(Calcit::EnumDef(_))) {
          match xs.get(3) {
            Some(Calcit::List(table)) => table.iter().filter(|b| !matches!(b, Calcit::Nil)).collect(),
            _ => vec![],
          }
        } else {
          xs.iter().skip(2).collect()
        };
        return branches.into_iter().all(|branch| {
          let Calcit::List(pair) = branch else {
            return true;
          };
          let (Some(pat), Some(body)) = (pair.first(), pair.get(1)) else {
            return true;
          };
          let shadowed = match pat {
            Calcit::List(ps) => ps
              .iter()
              .skip(1)
              .any(|item| matches!(item, Calcit::Local(loc) if loc.sym.as_ref() == target_sym && loc.idx == target_idx)),
            _ => false,
          };
          shadowed || local_only_used_as_direct_callee(body, target_sym, target_idx)
        });
      }
      if let Some(Calcit::Local(head_loc)) = xs.first()
        && head_loc.sym.as_ref() == target_sym
        && head_loc.idx == target_idx
      {
        return xs
          .iter()
          .skip(1)
          .all(|arg| local_only_used_as_direct_callee(arg, target_sym, target_idx));
      }
      xs.iter()
        .all(|child| local_only_used_as_direct_callee(child, target_sym, target_idx))
    }
    Calcit::Map(m) => m.iter().all(|(k, v)| {
      local_only_used_as_direct_callee(k, target_sym, target_idx) && local_only_used_as_direct_callee(v, target_sym, target_idx)
    }),
    Calcit::Set(s) => s.iter().all(|v| local_only_used_as_direct_callee(v, target_sym, target_idx)),
    _ => true,
  }
}

pub(super) fn specialize_method_hof_callbacks(
  receiver_ty: &Arc<CalcitTypeAnnotation>,
  method_name: &str,
  raw_args: &[&Calcit],
  args: &mut [TypedExpr],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  let expanded_recv = CalcitTypeAnnotation::expand_schema_alias(receiver_ty);
  match (expanded_recv.as_ref(), method_name, args.len()) {
    (
      CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem),
      "filter" | "map" | "any?" | "every?" | "find" | "find-index" | "each" | "group-by",
      1,
    ) => {
      specialize_callback_expr_arg(raw_args[0], &mut args[0], std::slice::from_ref(elem), None, scope, compiled);
    }
    (CalcitTypeAnnotation::List(elem), "apply", 1) => {
      specialize_callback_list_arg(raw_args[0], &mut args[0], std::slice::from_ref(elem), scope, compiled);
    }
    (CalcitTypeAnnotation::List(elem), "map-indexed", 1) => {
      specialize_callback_expr_arg(
        raw_args[0],
        &mut args[0],
        &[Arc::new(CalcitTypeAnnotation::Number), elem.clone()],
        None,
        scope,
        compiled,
      );
    }
    (CalcitTypeAnnotation::List(elem), "sort", 1) => {
      specialize_callback_expr_arg(raw_args[0], &mut args[0], &[elem.clone(), elem.clone()], None, scope, compiled);
    }
    (CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem), "fold" | "foldl" | "reduce", 2) => {
      let elem = elem.clone();
      let (seed_slice, cb_slice) = args.split_at_mut(1);
      let acc = converge_fold_empty_seed(&mut seed_slice[0], &cb_slice[0], std::slice::from_ref(&elem));
      specialize_callback_expr_arg(raw_args[1], &mut args[1], &[acc.clone(), elem], Some(&acc), scope, compiled);
    }
    (CalcitTypeAnnotation::Map(k, v), "map-list" | "filter" | "any?" | "every?" | "each", 1) => {
      let pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k.clone(), v.clone()])));
      specialize_callback_expr_arg(raw_args[0], &mut args[0], &[pair], None, scope, compiled);
    }
    (_, "map" | "and-then" | "filter", 1)
      if extract_option_inner_type(receiver_ty).is_some() || extract_option_inner_type(&expanded_recv).is_some() =>
    {
      if let Some(inner) = extract_option_inner_type(receiver_ty).or_else(|| extract_option_inner_type(&expanded_recv)) {
        specialize_callback_expr_arg(raw_args[0], &mut args[0], &[inner], None, scope, compiled);
      }
    }
    (_, "fold", 2) if extract_option_inner_type(receiver_ty).is_some() || extract_option_inner_type(&expanded_recv).is_some() => {
      if let Some(inner) = extract_option_inner_type(receiver_ty).or_else(|| extract_option_inner_type(&expanded_recv)) {
        let out = args[0].ty.clone();
        specialize_callback_expr_arg(raw_args[1], &mut args[1], &[inner], Some(&out), scope, compiled);
      }
    }
    (_, "map" | "and-then", 1)
      if extract_result_inner_types(receiver_ty).is_some() || extract_result_inner_types(&expanded_recv).is_some() =>
    {
      if let Some((ok_ty, _)) = extract_result_inner_types(receiver_ty).or_else(|| extract_result_inner_types(&expanded_recv)) {
        specialize_callback_expr_arg(raw_args[0], &mut args[0], &[ok_ty], None, scope, compiled);
      }
    }
    (_, "map-err" | "unwrap-or-else", 1)
      if extract_result_inner_types(receiver_ty).is_some() || extract_result_inner_types(&expanded_recv).is_some() =>
    {
      if let Some((_, err_ty)) = extract_result_inner_types(receiver_ty).or_else(|| extract_result_inner_types(&expanded_recv)) {
        specialize_callback_expr_arg(raw_args[0], &mut args[0], &[err_ty], None, scope, compiled);
      }
    }
    _ => {}
  }
}

fn fn_case_param_matches_arg(expected: &CalcitTypeAnnotation, actual: &Arc<CalcitTypeAnnotation>) -> bool {
  let exp_actual = CalcitTypeAnnotation::expand_schema_alias(actual);
  match expected {
    CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => {
      true
    }
    CalcitTypeAnnotation::List(_) => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_)),
    CalcitTypeAnnotation::Set(_) => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::Set(_)),
    CalcitTypeAnnotation::Map(_, _) => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::Map(_, _)),
    CalcitTypeAnnotation::String => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::String),
    CalcitTypeAnnotation::Number => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)),
    CalcitTypeAnnotation::Bool => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::Bool),
    CalcitTypeAnnotation::Tag => matches!(exp_actual.as_ref(), CalcitTypeAnnotation::Tag),
    _ => true,
  }
}

pub(super) fn specialize_fn_sig_callbacks(
  fn_sig: &CalcitFnTypeAnnotation,
  raw_args: &[&Calcit],
  args: &mut [TypedExpr],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  if !fn_sig.cases.is_empty()
    && let Some(matched_case) = fn_sig.cases.iter().find(|case_sig| {
      let arity = case_sig.call_arity();
      args.len() >= arity.min
        && arity.max.is_none_or(|m| args.len() <= m)
        && case_sig
          .arg_types
          .iter()
          .zip(args.iter())
          .all(|(exp, arg)| fn_case_param_matches_arg(exp, &arg.ty))
    })
  {
    specialize_fn_sig_callbacks(matched_case, raw_args, args, scope, compiled);
    return;
  }
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (expected, arg) in fn_sig.arg_types.iter().zip(args.iter()) {
    if !matches!(expected.as_ref(), CalcitTypeAnnotation::Fn(_)) || (!is_dynamic_expr_type(&arg.ty) && !arg.ty.contains_type_var()) {
      collect_type_var_bindings(expected, &arg.ty, &mut bindings);
    }
  }
  for (i, expected) in fn_sig.arg_types.iter().enumerate() {
    let Some(arg) = args.get_mut(i) else {
      break;
    };
    let Some(raw_arg) = raw_args.get(i) else {
      break;
    };
    if let Some(cb_sig) = expected.resolve_to_fn() {
      let param_tys: Vec<Arc<CalcitTypeAnnotation>> = cb_sig
        .arg_types
        .iter()
        .map(|t| normalize_lexical_type_vars(&t.substitute_type_vars(&bindings)))
        .collect();
      let ret_ty = normalize_lexical_type_vars(&cb_sig.return_type.substitute_type_vars(&bindings));
      let ret_hint = (!matches!(ret_ty.as_ref(), CalcitTypeAnnotation::Dynamic) && !ret_ty.contains_type_var()).then_some(&ret_ty);
      if param_tys
        .iter()
        .all(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic) && !t.contains_type_var())
      {
        specialize_callback_expr_arg(raw_arg, arg, &param_tys, ret_hint, scope, compiled);
      }
    }
  }
}

fn specialize_callback_list_arg(
  raw_list_arg: &Calcit,
  list_arg: &mut TypedExpr,
  expected_params: &[Arc<CalcitTypeAnnotation>],
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  let Calcit::List(raw_items) = raw_list_arg else {
    return;
  };
  if !matches!(raw_items.first(), Some(Calcit::Proc(CalcitProc::List))) {
    return;
  }
  let raw_elems: Vec<&Calcit> = raw_items.iter().skip(1).collect();
  let specialized_elems = match &mut list_arg.kind {
    TypedExprKind::ListLiteral { elements, .. } | TypedExprKind::TupleLiteral { elements }
      if elements.len() == raw_elems.len() && !elements.is_empty() =>
    {
      for (raw_fn, fn_expr) in raw_elems.iter().zip(elements.iter_mut()) {
        specialize_callback_expr_arg(raw_fn, fn_expr, expected_params, None, scope, compiled);
      }
      Some(std::mem::take(elements))
    }
    _ => None,
  };
  if let Some(elems) = specialized_elems {
    let elem_ty = infer_homogeneous_type(elems.iter().map(|e| &e.ty));
    list_arg.ty = Arc::new(CalcitTypeAnnotation::List(elem_ty.clone()));
    list_arg.kind = TypedExprKind::ListLiteral { elem_ty, elements: elems };
  }
}

pub(super) fn specialize_fn_map_left_callback(
  raw_f: &Calcit,
  f_expr: &mut TypedExpr,
  g_sig: &CalcitFnTypeAnnotation,
  expected_return: Option<&Arc<CalcitTypeAnnotation>>,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  if is_dynamic_expr_type(&g_sig.return_type) {
    return;
  }
  if g_sig.generics.is_empty() {
    specialize_callback_expr_arg(
      raw_f,
      f_expr,
      std::slice::from_ref(&g_sig.return_type),
      expected_return,
      scope,
      compiled,
    );
    return;
  }
  let mut rename_map: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let mut fresh_generics: Vec<Arc<str>> = Vec::with_capacity(g_sig.generics.len());
  for (gi, g) in g_sig.generics.iter().enumerate() {
    let bare = g.trim_start_matches('\'');
    let fresh_name: Arc<str> = Arc::from(format!("#fnmap_r_{gi}_{bare}"));
    let fresh_tv = Arc::new(CalcitTypeAnnotation::TypeVar(fresh_name.clone()));
    rename_map.insert(g.clone(), fresh_tv.clone());
    rename_map.insert(Arc::from(bare), fresh_tv.clone());
    rename_map.insert(Arc::from(format!("'{bare}")), fresh_tv);
    fresh_generics.push(fresh_name);
  }
  let renamed_g_ret = g_sig.return_type.substitute_free_type_vars(&rename_map);
  specialize_callback_expr_arg(
    raw_f,
    f_expr,
    std::slice::from_ref(&renamed_g_ret),
    expected_return,
    scope,
    compiled,
  );
  if let CalcitTypeAnnotation::Fn(f_sig) = f_expr.ty.as_ref()
    && f_sig.generics.is_empty()
  {
    fn mentions_exact_tv(ty: &CalcitTypeAnnotation, target: &str) -> bool {
      match ty {
        CalcitTypeAnnotation::TypeVar(v) => v.trim_start_matches('\'') == target,
        CalcitTypeAnnotation::List(e)
        | CalcitTypeAnnotation::Set(e)
        | CalcitTypeAnnotation::Ref(e, _)
        | CalcitTypeAnnotation::Nullable(e, _)
        | CalcitTypeAnnotation::Variadic(e) => mentions_exact_tv(e, target),
        CalcitTypeAnnotation::Map(k, v) => mentions_exact_tv(k, target) || mentions_exact_tv(v, target),
        CalcitTypeAnnotation::Tuple(xs)
        | CalcitTypeAnnotation::Struct(_, xs)
        | CalcitTypeAnnotation::Enum(_, xs)
        | CalcitTypeAnnotation::TypeRef(_, xs) => xs.iter().any(|x| mentions_exact_tv(x, target)),
        CalcitTypeAnnotation::Fn(inner) => {
          !inner.generics.iter().any(|g| g.trim_start_matches('\'') == target)
            && (inner.arg_types.iter().any(|a| mentions_exact_tv(a, target))
              || inner.rest_type.as_ref().is_some_and(|r| mentions_exact_tv(r, target))
              || mentions_exact_tv(&inner.return_type, target))
        }
        _ => false,
      }
    }
    let used_fresh: Vec<Arc<str>> = fresh_generics
      .iter()
      .filter(|fg| mentions_exact_tv(&f_expr.ty, fg.as_ref()))
      .cloned()
      .collect();
    if !used_fresh.is_empty() {
      let mut poly_f = f_sig.as_ref().clone();
      let renamed_bounds: Vec<crate::calcit::CalcitGenericBound> = g_sig
        .where_bounds
        .iter()
        .filter_map(|wb| {
          let bare = wb.name.trim_start_matches('\'');
          let mapped = rename_map.get(bare)?;
          let CalcitTypeAnnotation::TypeVar(fresh_nm) = mapped.as_ref() else {
            return None;
          };
          used_fresh.contains(fresh_nm).then(|| crate::calcit::CalcitGenericBound {
            name: fresh_nm.clone(),
            traits: wb.traits.clone(),
          })
        })
        .collect();
      poly_f.generics = Arc::new(used_fresh);
      poly_f.where_bounds = Arc::new(renamed_bounds);
      f_expr.ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(poly_f)));
    }
  }
}

pub(super) fn specialize_callback_expr_arg(
  raw_arg: &Calcit,
  arg: &mut TypedExpr,
  expected_params: &[Arc<CalcitTypeAnnotation>],
  expected_return: Option<&Arc<CalcitTypeAnnotation>>,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  specialize_callback_expr_arg_inner(raw_arg, arg, expected_params, expected_return, false, scope, compiled);
}

fn collect_tail_recur_rest<'a>(expr: &'a TypedExpr, fixed: usize, out: &mut Vec<&'a Arc<CalcitTypeAnnotation>>) {
  match &expr.kind {
    TypedExprKind::Recur(args) => out.extend(args.iter().skip(fixed).map(|arg| &arg.ty)),
    TypedExprKind::Do(body) | TypedExprKind::Let { body, .. } => {
      if let Some(tail) = body.last() {
        collect_tail_recur_rest(tail, fixed, out);
      }
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      collect_tail_recur_rest(then_branch, fixed, out);
      collect_tail_recur_rest(else_branch, fixed, out);
    }
    TypedExprKind::Match { arms, .. } => {
      for arm in arms {
        collect_tail_recur_rest(&arm.body, fixed, out);
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&try-catch" => {
      if let Some(TypedExpr {
        kind: TypedExprKind::Lambda(thunk),
        ..
      }) = args.first()
        && let Some(tail) = thunk.body.last()
      {
        collect_tail_recur_rest(tail, fixed, out);
      }
    }
    _ => {}
  }
}

pub(super) fn specialize_callback_expr_arg_inner(
  raw_arg: &Calcit,
  arg: &mut TypedExpr,
  expected_params: &[Arc<CalcitTypeAnnotation>],
  expected_return: Option<&Arc<CalcitTypeAnnotation>>,
  is_direct_iife: bool,
  scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  compiled: &program::CompiledProgram,
) {
  if expected_params.iter().any(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic)) {
    return;
  }
  if let Calcit::List(let_items) = raw_arg
    && matches!(let_items.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
    && let_items.len() >= 3
    && let Some(raw_last) = let_items.get(let_items.len() - 1)
  {
    if let TypedExprKind::Let { binding, init, body } = &mut arg.kind
      && let Some(body_last) = body.last_mut()
    {
      let mut inner_scope = scope.clone();
      if binding.idx != u16::MAX {
        inner_scope.insert((binding.sym.clone(), binding.idx), init.ty.clone());
      }
      specialize_callback_expr_arg_inner(
        raw_last,
        body_last,
        expected_params,
        expected_return,
        is_direct_iife,
        &mut inner_scope,
        compiled,
      );
      arg.ty = body_last.ty.clone();
    }
    return;
  }
  if let Calcit::Import(import) = raw_arg
    && matches!(arg.kind, TypedExprKind::GlobalRef { .. })
    && let Some(sig) = arg.ty.resolve_to_fn()
  {
    let arity = sig.call_arity();
    if !sig.generics.is_empty()
      && sig.where_bounds.is_empty()
      && expected_params.len() >= arity.min
      && arity.max.is_none_or(|max| expected_params.len() <= max)
    {
      let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      for (idx, actual) in expected_params.iter().enumerate() {
        if let Some(pattern) = sig.arg_types.get(idx).or(sig.rest_type.as_ref()) {
          collect_type_var_bindings(pattern, actual, &mut bindings);
        }
      }
      if !bindings.is_empty() {
        let mut new_sig = sig.as_ref().clone();
        new_sig.generics = Arc::new(vec![]);
        new_sig.where_bounds = Arc::new(vec![]);
        new_sig.arg_types = sig.arg_types.iter().map(|t| t.substitute_type_vars(&bindings)).collect();
        new_sig.rest_type = sig.rest_type.as_ref().map(|ty| ty.substitute_type_vars(&bindings));
        let sub_ret = sig.return_type.substitute_type_vars(&bindings);
        new_sig.return_type = if sub_ret.contains_type_var() {
          expected_return.cloned().unwrap_or_else(|| normalize_lexical_type_vars(&sub_ret))
        } else {
          sub_ret
        };
        arg.ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(new_sig)));
      }
    } else if is_dynamic_expr_type(&arg.ty) && !is_dynamic_expr_type(&sig.return_type) {
      let mut params = Vec::with_capacity(expected_params.len());
      let mut call_args = Vec::with_capacity(expected_params.len());
      for (i, ty) in expected_params.iter().enumerate() {
        let sym: Arc<str> = Arc::from(format!("__cb_arg_{i}"));
        let idx = (60_100 + i) as u16;
        params.push(TypedParam {
          sym: sym.clone(),
          idx,
          ty: ty.clone(),
        });
        call_args.push(TypedExpr {
          ty: ty.clone(),
          kind: TypedExprKind::Local { sym, idx },
          location: None,
        });
      }
      let ret_ty = normalize_lexical_type_vars(&sig.return_type);
      let lambda = TypedFn {
        params,
        rest_param: None,
        return_ty: ret_ty.clone(),
        body: vec![TypedExpr {
          ty: ret_ty,
          kind: TypedExprKind::CallDirect {
            callee_ns: import.ns.clone(),
            callee_def: import.def.clone(),
            args: call_args,
          },
          location: None,
        }],
        export_kind: TypedExportKind::Normal,
        is_async: sig.is_async_invocation(),
      };
      arg.ty = fn_type_from_typed_fn(&lambda);
      arg.kind = TypedExprKind::Lambda(lambda);
    }
    return;
  }
  if let Calcit::List(comb_items) = raw_arg {
    let comb_spec: Option<(&str, &Calcit, &Calcit)> = if comb_items.len() == 5
      && matches!(comb_items.first(), Some(Calcit::Proc(CalcitProc::NativeTraitCall)))
      && let Some(tag) = comb_items.get(2).and_then(extract_tag_from_calcit)
      && matches!(tag.ref_str(), "mappend" | "map")
    {
      let op = if tag.ref_str() == "mappend" { "mappend" } else { "map" };
      Some((op, &comb_items[3], &comb_items[4]))
    } else if comb_items.len() == 3 {
      match comb_items.first() {
        Some(Calcit::Import(imp)) if imp.ns.as_ref() == CORE_NS && matches!(imp.def.as_ref(), "&fn:mappend" | "&fn:map") => {
          Some((imp.def.as_ref().trim_start_matches("&fn:"), &comb_items[1], &comb_items[2]))
        }
        Some(Calcit::Import(imp)) if imp.ns.as_ref() == CALCIT_INTERNAL_NS => {
          match lookup_synthesized_impl_method_name(imp.ns.as_ref(), imp.def.as_ref(), compiled) {
            Some("mappend") => Some(("mappend", &comb_items[1], &comb_items[2])),
            Some("map") => Some(("map", &comb_items[1], &comb_items[2])),
            _ => None,
          }
        }
        Some(Calcit::Method(m, MethodKind::Invoke(_))) if matches!(m.as_ref(), "mappend" | "map") => {
          Some((m.as_ref(), &comb_items[1], &comb_items[2]))
        }
        _ => None,
      }
    } else {
      None
    };
    if let Some((op_kind, raw_f, raw_g)) = comb_spec {
      if op_kind == "mappend" {
        match &mut arg.kind {
          TypedExprKind::CallDirect {
            callee_ns,
            callee_def,
            args: c_args,
          } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&fn:mappend" && c_args.len() == 2 => {
            specialize_callback_expr_arg(raw_f, &mut c_args[0], expected_params, expected_return, scope, compiled);
            specialize_callback_expr_arg(raw_g, &mut c_args[1], expected_params, expected_return, scope, compiled);
            if !is_dynamic_expr_type(&c_args[0].ty) {
              arg.ty = c_args[0].ty.clone();
            } else if !is_dynamic_expr_type(&c_args[1].ty) {
              arg.ty = c_args[1].ty.clone();
            }
            return;
          }
          TypedExprKind::CallMethod {
            receiver,
            method,
            args: m_args,
          } if method.as_ref() == "mappend" && m_args.len() == 1 => {
            specialize_callback_expr_arg(raw_f, receiver, expected_params, expected_return, scope, compiled);
            specialize_callback_expr_arg(raw_g, &mut m_args[0], expected_params, expected_return, scope, compiled);
            if !is_dynamic_expr_type(&receiver.ty) {
              arg.ty = receiver.ty.clone();
            } else if !is_dynamic_expr_type(&m_args[0].ty) {
              arg.ty = m_args[0].ty.clone();
            }
            return;
          }
          TypedExprKind::TraitCall {
            method,
            receiver,
            args: t_args,
            ..
          } if method.ref_str() == "mappend" && t_args.len() == 1 => {
            specialize_callback_expr_arg(raw_f, receiver, expected_params, expected_return, scope, compiled);
            specialize_callback_expr_arg(raw_g, &mut t_args[0], expected_params, expected_return, scope, compiled);
            if !is_dynamic_expr_type(&receiver.ty) {
              arg.ty = receiver.ty.clone();
            } else if !is_dynamic_expr_type(&t_args[0].ty) {
              arg.ty = t_args[0].ty.clone();
            }
            return;
          }
          _ => {}
        }
      } else if op_kind == "map" {
        let specialize_map_pair = |f_expr: &mut TypedExpr,
                                   g_expr: &mut TypedExpr,
                                   scope: &mut HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>|
         -> Option<Arc<CalcitTypeAnnotation>> {
          specialize_callback_expr_arg(raw_g, g_expr, expected_params, None, scope, compiled);
          let mut g_sig = g_expr.ty.resolve_to_fn()?.as_ref().clone();
          if is_dynamic_expr_type(&g_sig.return_type)
            && matches!(raw_g, Calcit::Import(imp) if imp.ns.as_ref() == CORE_NS && imp.def.as_ref() == "identity")
            && expected_params.len() == 1
          {
            g_sig.arg_types = expected_params.to_vec();
            g_sig.return_type = expected_params[0].clone();
            g_expr.ty = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(g_sig.clone())));
          }
          specialize_fn_map_left_callback(raw_f, f_expr, &g_sig, expected_return, scope, compiled);
          let f_sig = f_expr.ty.resolve_to_fn()?;
          Some(compose_fn_map_signature(&f_sig, &g_sig))
        };
        match &mut arg.kind {
          TypedExprKind::CallDirect {
            callee_ns,
            callee_def,
            args: c_args,
          } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&fn:map" && c_args.len() == 2 => {
            let (left, right) = c_args.split_at_mut(1);
            if let Some(composed_ty) = specialize_map_pair(&mut left[0], &mut right[0], scope) {
              arg.ty = composed_ty;
            }
            return;
          }
          TypedExprKind::CallMethod {
            receiver,
            method,
            args: m_args,
          } if method.as_ref() == "map" && m_args.len() == 1 => {
            if let Some(composed_ty) = specialize_map_pair(receiver, &mut m_args[0], scope) {
              arg.ty = composed_ty;
            }
            return;
          }
          TypedExprKind::TraitCall {
            method,
            receiver,
            args: t_args,
            ..
          } if method.ref_str() == "map" && t_args.len() == 1 => {
            if let Some(composed_ty) = specialize_map_pair(receiver, &mut t_args[0], scope) {
              arg.ty = composed_ty;
            }
            return;
          }
          _ => {}
        }
      }
    }
  }
  let has_explicit_user_hint = match raw_arg {
    Calcit::List(fn_items) if matches!(fn_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => {
      fn_items.get(3).is_some_and(|first_body| match first_body {
        Calcit::List(xs) => {
          matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _)))
            && !matches!(xs.call_kind(), crate::calcit::CalcitCallKind::GeneratedFnHint)
        }
        _ => false,
      })
    }
    _ => false,
  };
  let needs_specialization = match &arg.kind {
    TypedExprKind::Lambda(lambda) => {
      if matches!(raw_arg, Calcit::Proc(_)) {
        is_dynamic_expr_type(&arg.ty)
          || lambda.params.len() != expected_params.len()
          || (lambda.params.len() == expected_params.len()
            && (lambda.params.iter().any(|p| p.ty.contains_type_var()) || lambda.return_ty.contains_type_var()))
      } else {
        (lambda.params.len() == expected_params.len() || (lambda.rest_param.is_some() && lambda.params.len() <= expected_params.len()))
          && (!has_explicit_user_hint
            || (is_direct_iife
              && (lambda.params.iter().any(|p| is_dynamic_expr_type(&p.ty))
                || lambda.rest_param.as_ref().is_some_and(|rp| is_dynamic_expr_type(&rp.ty)))))
          && (lambda
            .params
            .iter()
            .any(|p| is_dynamic_expr_type(&p.ty) || p.ty.contains_type_var() || matches!(p.ty.as_ref(), CalcitTypeAnnotation::Unit))
            || lambda.rest_param.as_ref().is_some_and(|rp| is_dynamic_expr_type(&rp.ty))
            || (!has_explicit_user_hint && is_dynamic_expr_type(&lambda.return_ty)))
      }
    }
    _ => false,
  };
  if !needs_specialization {
    return;
  }
  match raw_arg {
    Calcit::Proc(proc) => {
      let mut params = Vec::with_capacity(expected_params.len());
      let mut call_args = Vec::with_capacity(expected_params.len());
      for (i, exp_ty) in expected_params.iter().enumerate() {
        let sym: Arc<str> = Arc::from(format!("__proc_arg_{i}"));
        let idx = (60_000 + i) as u16;
        params.push(TypedParam {
          sym: sym.clone(),
          idx,
          ty: exp_ty.clone(),
        });
        call_args.push(TypedExpr {
          ty: exp_ty.clone(),
          kind: TypedExprKind::Local { sym, idx },
          location: None,
        });
      }
      let ret_ty = infer_proc_return_type(*proc, &call_args);
      let return_ty = if is_dynamic_expr_type(&ret_ty) {
        expected_return
          .filter(|t| !matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never) && !t.contains_type_var())
          .cloned()
          .unwrap_or_else(|| ret_ty.clone())
      } else {
        ret_ty.clone()
      };
      let lambda = TypedFn {
        params,
        rest_param: None,
        return_ty,
        body: vec![TypedExpr {
          ty: ret_ty,
          kind: TypedExprKind::CallProc {
            proc: *proc,
            args: call_args,
          },
          location: None,
        }],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      };
      arg.ty = fn_type_from_typed_fn(&lambda);
      arg.kind = TypedExprKind::Lambda(lambda);
    }
    Calcit::List(fn_items) if matches!(fn_items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => {
      let embedded = extract_embedded_hint_fn_schema(fn_items);
      let (embedded_features, embedded_open) = embedded
        .as_ref()
        .and_then(|s| s.resolve_to_fn().map(|sig| (sig.features.clone(), sig.open_reason)))
        .unwrap_or_else(|| (Arc::new(HashSet::new()), Default::default()));
      let mut cb_scope = scope.clone();
      let mut params = Vec::new();
      let mut rest_param = None;
      if let Some(Calcit::List(raw_params)) = fn_items.get(2) {
        let mut next_is_rest = false;
        let mut idx_pos = 0usize;
        for raw_p in raw_params.iter() {
          match raw_p {
            Calcit::Syntax(CalcitSyntax::ArgSpread, _) => next_is_rest = true,
            Calcit::Local(local) => {
              let local_ty = normalize_lexical_type_vars(&local.type_info);
              let expected_ty = expected_params.get(idx_pos);
              let ty = if !is_dynamic_expr_type(&local_ty)
                && (!local_ty.contains_type_var() || expected_ty.is_some_and(|exp| type_has_empty_never_slot(exp)))
              {
                local_ty
              } else if !next_is_rest {
                expected_ty.cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone())
              } else {
                let elem_ty = if idx_pos < expected_params.len() {
                  infer_homogeneous_type(expected_params[idx_pos..].iter())
                } else {
                  Arc::new(CalcitTypeAnnotation::Never)
                };
                Arc::new(CalcitTypeAnnotation::List(elem_ty))
              };
              cb_scope.insert((local.sym.clone(), local.idx), ty.clone());
              cb_scope.insert((Arc::from(format!("#override:{}", local.sym)), local.idx), ty.clone());
              let param = TypedParam {
                sym: local.sym.clone(),
                idx: local.idx,
                ty,
              };
              if next_is_rest {
                rest_param = Some(param);
                next_is_rest = false;
              } else {
                params.push(param);
                idx_pos += 1;
              }
            }
            _ => {}
          }
        }
      }
      let mut body: Vec<TypedExpr> = fn_items
        .iter()
        .skip(3)
        .filter(|item| !is_hint_fn_form(item))
        .map(|item| lower_expr(item, &mut cb_scope, compiled))
        .collect();
      if is_direct_iife
        && !has_explicit_user_hint
        && let Some(rest) = rest_param.as_mut()
        && matches!(rest.ty.as_ref(), CalcitTypeAnnotation::List(item) if matches!(item.as_ref(), CalcitTypeAnnotation::Never))
        && let Some(tail) = body.last()
      {
        let mut tails = Vec::new();
        collect_tail_recur_rest(tail, params.len(), &mut tails);
        let inferred = infer_homogeneous_type(tails.into_iter());
        if !is_dynamic_expr_type(&inferred) && !matches!(inferred.as_ref(), CalcitTypeAnnotation::Never) {
          rest.ty = Arc::new(CalcitTypeAnnotation::List(inferred));
          cb_scope.insert((rest.sym.clone(), rest.idx), rest.ty.clone());
          cb_scope.insert((Arc::from(format!("#override:{}", rest.sym)), rest.idx), rest.ty.clone());
          body = fn_items
            .iter()
            .skip(3)
            .filter(|item| !is_hint_fn_form(item))
            .map(|item| lower_expr(item, &mut cb_scope, compiled))
            .collect();
        }
      }
      coerce_non_tail_statements_to_unit(&mut body);
      let declared_ret = embedded
        .as_ref()
        .and_then(|s| s.resolve_to_fn())
        .map(|sig| normalize_lexical_type_vars(&sig.return_type))
        .filter(|t| {
          !t.contains_type_var()
            && if has_explicit_user_hint {
              !matches!(t.as_ref(), CalcitTypeAnnotation::Dynamic)
            } else {
              !is_dynamic_expr_type(t)
            }
        });
      let inferred_ret = body
        .last()
        .map(|e| e.ty.clone())
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Unit));
      let return_ty = declared_ret
        .or_else(|| {
          expected_return
            .filter(|t| !is_dynamic_expr_type(t) && !matches!(t.as_ref(), CalcitTypeAnnotation::Never))
            .cloned()
        })
        .unwrap_or(inferred_ret);
      if !matches!(return_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
        && let Some(tail) = body.last_mut()
      {
        coerce_expr_to_expected_type(tail, &return_ty);
      }
      let is_async = embedded
        .as_ref()
        .and_then(|s| s.resolve_to_fn())
        .is_some_and(|sig| sig.is_async_invocation())
        || fn_items.iter().skip(3).any(CalcitTypeAnnotation::hint_form_marks_async)
        || body.iter().any(expr_has_direct_await);
      let lambda = TypedFn {
        params,
        rest_param,
        return_ty,
        body,
        export_kind: TypedExportKind::Normal,
        is_async,
      };
      arg.ty = fn_type_from_typed_fn_full(&lambda, embedded_features, embedded_open);
      arg.kind = TypedExprKind::Lambda(lambda);
    }
    Calcit::Fn { info, .. } => {
      let synth_fn = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        arg_types: expected_params.to_vec(),
        return_type: expected_return.cloned().unwrap_or_else(|| DYNAMIC_TYPE.clone()),
        fn_kind: crate::calcit::SchemaKind::Fn,
        rest_type: None,
        features: Arc::new(HashSet::new()),
      })));
      let mut lambda = lower_runtime_fn(info, Some(&synth_fn), compiled);
      if matches!(lambda.return_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
        && let Some(last) = lambda.body.last()
        && !matches!(last.ty.as_ref(), CalcitTypeAnnotation::Dynamic)
      {
        lambda.return_ty = last.ty.clone();
      }
      arg.ty = fn_type_from_typed_fn(&lambda);
      arg.kind = TypedExprKind::Lambda(lambda);
    }
    _ => {}
  }
}
