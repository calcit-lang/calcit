//! Whole-program SCC greatest fixed-point `@borrow` parameter inference.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::CalcitTypeAnnotation;
use crate::typed_ir::{TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedProgram};

use super::ir::{ParamOwnership, PerceusLocal, proc_arg_supports_borrow};
use super::ownership::classify_ownership;
use super::reuse::{
  ReuseCandidate, collect_free_locals_in_fn, expr_consumes_local, expr_mentions_local, fn_mutates_projected_cow_field,
  for_each_non_binding_typed_expr_child, insert_match_arm_bindings, match_arm_shadows_local, same_nominal_struct,
  tail_can_reuse_candidate, tail_constructs_same_struct,
};

pub(super) type FnKey = (Arc<str>, Arc<str>);
pub(super) type BorrowSigMap = HashMap<FnKey, Vec<ParamOwnership>>;

fn is_concrete_heap_param_type(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::TypeSlot(_) => false,
    _ => classify_ownership(ty).is_heap_managed(),
  }
}

/// Infer read-only `@borrow` parameter ownership across all top-level `Normal`
/// non-variadic functions in `program` via monotone greatest-fixed-point
/// contraction, upholding all four Perceus borrow safety invariants:
///
/// - **Invariant A (no escape / read-only use)**: a borrowed parameter may only
///   appear in `StructFieldGet.target`, `Match.scrutinee`, a `Borrowed` slot of
///   `CallDirect`, a `Borrowed` slot of `Recur`, or a borrow-aware `CallProc`.
/// - **Invariant B (preserve in-place `DropReuse`)**: parameters eligible for
///   in-place `StructFieldUpdate` / `Match` / `Let` / `StructConstruct` reuse
///   stay `Owned` so `rc == 1` zero-allocation reuse is never forfeited.
/// - **Invariant C (`Recur` cross-iteration liveness)**: every `Recur` argument
///   flowing into a `Borrowed` parameter slot must be an unshadowed `Borrowed`
///   parameter of the same enclosing function.
/// - **Invariant D (caller aliasing safety)**: enforced during `CallDirect`
///   lowering by keeping dead caller-owned borrowed arguments alive across the
///   call and dropping them after return, automatically `Dup`ping any aliased
///   `Owned` argument slot.
pub(super) fn infer_borrowed_params(program: &TypedProgram) -> BorrowSigMap {
  let mut candidates: Vec<(FnKey, &TypedFn)> = Vec::new();
  let mut borrow_map: BorrowSigMap = HashMap::new();

  for (ns, module) in &program.modules {
    for (name, def) in &module.defs {
      if let TypedDefKind::Function(typed_fn) = &def.kind
        && matches!(typed_fn.export_kind, TypedExportKind::Normal)
        && typed_fn.rest_param.is_none()
        && !typed_fn.body.is_empty()
      {
        let mut local_counts: HashMap<PerceusLocal, usize> = HashMap::new();
        for p in &typed_fn.params {
          *local_counts.entry(PerceusLocal::from_param(p)).or_insert(0) += 1;
        }
        let key = (ns.clone(), name.clone());
        let reuse_params = collect_reuse_candidate_params(typed_fn, &key, program);
        let ownerships: Vec<ParamOwnership> = typed_fn
          .params
          .iter()
          .enumerate()
          .map(|(idx, p)| {
            let local = PerceusLocal::from_param(p);
            if is_concrete_heap_param_type(p.ty.as_ref())
              && local_counts.get(&local).copied().unwrap_or(0) == 1
              && !reuse_params.contains(&idx)
            {
              ParamOwnership::Borrowed
            } else {
              ParamOwnership::Owned
            }
          })
          .collect();
        borrow_map.insert(key.clone(), ownerships);
        candidates.push((key, typed_fn));
      }
    }
  }

  // Monotone greatest-fixed-point contraction across the whole call graph (including SCCs).
  loop {
    let mut changed = false;
    for (key, typed_fn) in &candidates {
      let current = borrow_map.get(key).expect("candidate present").clone();
      if !current.iter().any(|o| o.is_borrowed()) {
        continue;
      }
      let demoted = find_demoted_borrowed_params(typed_fn, &current, &borrow_map);
      if !demoted.is_empty() {
        let entry = borrow_map.get_mut(key).expect("candidate present");
        for idx in demoted {
          if entry[idx].is_borrowed() {
            entry[idx] = ParamOwnership::Owned;
            changed = true;
          }
        }
      }
    }
    if !changed {
      break;
    }
  }

  borrow_map
}

/// Invariant B: collect parameter indices of `typed_fn` that are eligible for
/// in-place `DropReuse` (`StructFieldUpdate`, `Match`, `Let`, or `StructConstruct`),
/// or whose projected COW collection fields are mutated in-place, so they stay
/// `Owned` and preserve zero-allocation `rc == 1` reuse.
fn collect_reuse_candidate_params(typed_fn: &TypedFn, fn_key: &FnKey, program: &TypedProgram) -> BTreeSet<usize> {
  let mut param_map: HashMap<PerceusLocal, (usize, Arc<CalcitTypeAnnotation>)> = HashMap::new();
  let mut reuse_indices = BTreeSet::new();
  for (i, p) in typed_fn.params.iter().enumerate() {
    if classify_ownership(p.ty.as_ref()).is_heap_managed() {
      let local = PerceusLocal::from_param(p);
      if p.ty.resolve_to_struct().is_some() && fn_mutates_projected_cow_field(typed_fn, fn_key, &local, program) {
        reuse_indices.insert(i);
      }
      param_map.insert(local, (i, p.ty.clone()));
    }
  }
  if param_map.is_empty() {
    return reuse_indices;
  }
  let shadowed = HashSet::new();
  for expr in &typed_fn.body {
    scan_reuse_candidate_params_in_expr(expr, &param_map, &shadowed, &mut reuse_indices);
  }
  reuse_indices
}

fn scan_reuse_candidate_params_in_expr(
  expr: &TypedExpr,
  param_map: &HashMap<PerceusLocal, (usize, Arc<CalcitTypeAnnotation>)>,
  shadowed: &HashSet<PerceusLocal>,
  out: &mut BTreeSet<usize>,
) {
  match &expr.kind {
    TypedExprKind::StructFieldUpdate { target, updates } => {
      if let TypedExprKind::Local { sym, idx } = &target.kind {
        let local = PerceusLocal::new(sym.clone(), *idx);
        if !shadowed.contains(&local)
          && let Some(&(p_idx, _)) = param_map.get(&local)
          && !updates.iter().any(|u| expr_consumes_local(&u.value, &local))
        {
          out.insert(p_idx);
        }
      }
      scan_reuse_candidate_params_in_expr(target, param_map, shadowed, out);
      for u in updates {
        scan_reuse_candidate_params_in_expr(&u.value, param_map, shadowed, out);
      }
    }
    TypedExprKind::Match { scrutinee, enum_def, arms } => {
      if let TypedExprKind::Local { sym, idx } = &scrutinee.kind {
        let local = PerceusLocal::new(sym.clone(), *idx);
        if !shadowed.contains(&local)
          && let Some((p_idx, bound_ty)) = param_map.get(&local)
        {
          let cand = ReuseCandidate {
            local: local.clone(),
            ty: bound_ty.clone(),
            enum_def: enum_def
              .clone()
              .or_else(|| scrutinee.ty.resolve_to_enum().map(Arc::new))
              .or_else(|| bound_ty.resolve_to_enum().map(Arc::new)),
            struct_def: scrutinee
              .ty
              .resolve_to_struct()
              .or_else(|| bound_ty.resolve_to_struct())
              .map(Arc::new),
          };
          let any_arm_reuses = arms
            .iter()
            .any(|arm| !match_arm_shadows_local(&arm.pattern, &local) && tail_can_reuse_candidate(&arm.body, &cand));
          if any_arm_reuses {
            out.insert(*p_idx);
          }
        }
      }
      scan_reuse_candidate_params_in_expr(scrutinee, param_map, shadowed, out);
      for arm in arms {
        let mut arm_shadowed = shadowed.clone();
        insert_match_arm_bindings(&arm.pattern, &mut arm_shadowed);
        scan_reuse_candidate_params_in_expr(&arm.body, param_map, &arm_shadowed, out);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      if let Some((tail, pre_tail)) = body.split_last() {
        let binding_local = PerceusLocal::from_param(binding);
        for (local, (p_idx, bound_ty)) in param_map {
          if !shadowed.contains(local)
            && *local != binding_local
            && expr_mentions_local(init, local)
            && !expr_consumes_local(init, local)
            && !pre_tail.iter().any(|e| expr_consumes_local(e, local))
          {
            let struct_def = bound_ty.resolve_to_struct().map(Arc::new);
            if struct_def.is_some() && tail_constructs_same_struct(tail, local, struct_def.as_ref(), bound_ty) {
              out.insert(*p_idx);
            }
          }
        }
      }
      scan_reuse_candidate_params_in_expr(init, param_map, shadowed, out);
      let mut inner_shadowed = shadowed.clone();
      inner_shadowed.insert(PerceusLocal::from_param(binding));
      for e in body {
        scan_reuse_candidate_params_in_expr(e, param_map, &inner_shadowed, out);
      }
    }
    TypedExprKind::StructConstruct { struct_def, fields } => {
      for (local, (p_idx, bound_ty)) in param_map {
        if !shadowed.contains(local)
          && fields.iter().any(|(_, v)| expr_mentions_local(v, local))
          && !fields.iter().any(|(_, v)| expr_consumes_local(v, local))
        {
          let p_struct_def = bound_ty.resolve_to_struct().map(Arc::new);
          if p_struct_def.is_some() && same_nominal_struct(p_struct_def.as_ref(), bound_ty, struct_def.as_ref(), &expr.ty) {
            out.insert(*p_idx);
          }
        }
      }
      for (_, v) in fields {
        scan_reuse_candidate_params_in_expr(v, param_map, shadowed, out);
      }
    }
    _ => for_each_non_binding_typed_expr_child(expr, |c| {
      scan_reuse_candidate_params_in_expr(c, param_map, shadowed, out);
    }),
  }
}

/// Invariants A & C: find any currently-`Borrowed` parameters of `typed_fn` that
/// must be demoted to `Owned` given the current whole-program `borrow_map`.
fn find_demoted_borrowed_params(
  typed_fn: &TypedFn,
  current_ownership: &[ParamOwnership],
  borrow_map: &BorrowSigMap,
) -> BTreeSet<usize> {
  let mut borrowed_param_idx: HashMap<PerceusLocal, usize> = HashMap::new();
  for (i, p) in typed_fn.params.iter().enumerate() {
    if current_ownership.get(i).is_some_and(|o| o.is_borrowed()) {
      borrowed_param_idx.insert(PerceusLocal::from_param(p), i);
    }
  }
  let mut demoted = BTreeSet::new();
  if borrowed_param_idx.is_empty() {
    return demoted;
  }
  let shadowed = HashSet::new();
  for expr in &typed_fn.body {
    check_borrow_expr_in_fn(expr, current_ownership, &borrowed_param_idx, borrow_map, &shadowed, &mut demoted);
  }
  demoted
}

fn check_borrow_expr_in_fn(
  expr: &TypedExpr,
  current_ownership: &[ParamOwnership],
  borrowed_param_idx: &HashMap<PerceusLocal, usize>,
  borrow_map: &BorrowSigMap,
  shadowed: &HashSet<PerceusLocal>,
  demoted: &mut BTreeSet<usize>,
) {
  let is_active_borrowed_local = |e: &TypedExpr, shad: &HashSet<PerceusLocal>| -> bool {
    if let TypedExprKind::Local { sym, idx } = &e.kind {
      let local = PerceusLocal::new(sym.clone(), *idx);
      !shad.contains(&local) && borrowed_param_idx.contains_key(&local)
    } else {
      false
    }
  };

  match &expr.kind {
    TypedExprKind::Local { sym, idx } => {
      let local = PerceusLocal::new(sym.clone(), *idx);
      if !shadowed.contains(&local)
        && let Some(&p_idx) = borrowed_param_idx.get(&local)
      {
        demoted.insert(p_idx);
      }
    }

    TypedExprKind::StructFieldGet { target, .. } => {
      if !is_active_borrowed_local(target, shadowed) {
        check_borrow_expr_in_fn(target, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
    }

    TypedExprKind::Match { scrutinee, arms, .. } => {
      if !is_active_borrowed_local(scrutinee, shadowed) {
        check_borrow_expr_in_fn(scrutinee, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
      for arm in arms {
        let mut arm_shadowed = shadowed.clone();
        insert_match_arm_bindings(&arm.pattern, &mut arm_shadowed);
        check_borrow_expr_in_fn(&arm.body, current_ownership, borrowed_param_idx, borrow_map, &arm_shadowed, demoted);
      }
    }

    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      let callee_sig = borrow_map.get(&(callee_ns.clone(), callee_def.clone()));
      for (k, arg) in args.iter().enumerate() {
        let slot_borrowed = callee_sig.is_some_and(|sig| sig.len() == args.len() && sig[k].is_borrowed());
        if slot_borrowed && is_active_borrowed_local(arg, shadowed) {
          continue;
        }
        check_borrow_expr_in_fn(arg, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
    }

    TypedExprKind::CallProc { proc, args } => {
      for (k, arg) in args.iter().enumerate() {
        if proc_arg_supports_borrow(*proc, k, args.len()) && is_active_borrowed_local(arg, shadowed) {
          continue;
        }
        check_borrow_expr_in_fn(arg, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      }
    }

    TypedExprKind::Recur(args) => {
      // Invariant C: every `Recur` argument flowing into a `Borrowed` slot must
      // be an unshadowed `Borrowed` parameter of the same function.
      if args.len() != current_ownership.len() {
        for (k, o) in current_ownership.iter().enumerate() {
          if o.is_borrowed() {
            demoted.insert(k);
          }
        }
        for arg in args {
          check_borrow_expr_in_fn(arg, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
        }
      } else {
        for (k, arg) in args.iter().enumerate() {
          if current_ownership[k].is_borrowed() {
            if is_active_borrowed_local(arg, shadowed) {
              continue;
            }
            demoted.insert(k);
          }
          check_borrow_expr_in_fn(arg, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
        }
      }
    }

    TypedExprKind::Let { binding, init, body } => {
      check_borrow_expr_in_fn(init, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
      let mut inner_shadowed = shadowed.clone();
      inner_shadowed.insert(PerceusLocal::from_param(binding));
      for item in body {
        check_borrow_expr_in_fn(item, current_ownership, borrowed_param_idx, borrow_map, &inner_shadowed, demoted);
      }
    }

    TypedExprKind::Lambda(inner) => {
      for (free_local, _) in collect_free_locals_in_fn(inner) {
        if !shadowed.contains(&free_local)
          && let Some(&p_idx) = borrowed_param_idx.get(&free_local)
        {
          demoted.insert(p_idx);
        }
      }
    }

    _ => for_each_non_binding_typed_expr_child(expr, |c| {
      check_borrow_expr_in_fn(c, current_ownership, borrowed_param_idx, borrow_map, shadowed, demoted);
    }),
  }
}
