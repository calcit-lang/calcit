//! Shared `List<T>` collection pipeline stream fusion for [`TypedProgram`].
//!
//! Fuses adjacent `List<T>` higher-order combinators (`map`, `filter`, `foldl`/`fold`/`reduce`)
//! with inline non-async, non-variadic, non-recursive `Lambda` callbacks bottom-up to a fixpoint
//! inside [`super::optimize_typed_program`] so JS, Native `TypedIrEvaluator`, and WASM backends
//! all receive single-pass fused pipelines automatically:
//!
//! 1. `map(map(xs, fn(x) -> e1), fn(y) -> e2)`
//!    -> `map(xs, fn(x_f) -> let y_f = e1[x:=x_f] in e2[y:=y_f])`
//! 2. `filter(filter(xs, fn(x) -> p1), fn(y) -> p2)`
//!    -> `filter(xs, fn(x_f) -> if p1[x:=x_f] then p2[y:=x_f] else false)`
//! 3. `foldl(map(xs, fn(x) -> e1), init, fn(acc, y) -> step)` (pure `init`)
//!    -> `foldl(xs, init, fn(acc_f, x_f) -> let y_f = e1[x:=x_f] in step[acc:=acc_f, y:=y_f])`
//! 4. `foldl(filter(xs, fn(x) -> pred), init, fn(acc, y) -> step)` (pure `init`)
//!    -> `foldl(xs, init, fn(acc_f, x_f) -> if pred[x:=x_f] then step[acc:=acc_f, y:=x_f] else acc_f)`
//!
//! Every synthesized `Lambda`, `Let`, and `If` preserves [`crate::typed_ir_lint`] invariants:
//! - fresh `TypedParam.idx` values allocated strictly above `max_local_idx_in_def`;
//! - unioned callback effect features (`:io`, `:state`, `:js-ffi`, etc.) on the fused `Fn` type;
//! - exact `TypedExpr.ty` and `TypedFn.return_ty` preservation (skipping `TypeVar` / `TypeSlot` / `Dynamic`);
//! - `foldl` `init` purity verified via [`super::is_pure_expr_with_impure_consts`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CORE_NS, CalcitFnTypeAnnotation, CalcitProc, CalcitTypeAnnotation, NodeLocation};
use crate::typed_ir::{
  TypedDef, TypedDefKind, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedMatchPattern, TypedParam,
};

use super::{OptPurityContext, TypedIrOptStats, is_pure_expr_with_impure_consts};

pub(super) type LocalKey = (u16, Arc<str>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListHofKind {
  Map,
  Filter,
  Foldl,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FusionRule {
  MapMap,
  FilterFilter,
  FoldlMap,
  FoldlFilter,
}

pub(super) fn fuse_collection_pipelines_in_def(def: &mut TypedDef, ctx: &OptPurityContext, stats: &mut TypedIrOptStats) {
  let max_idx = max_local_idx_in_def(def);
  let mut next_idx: Option<u16> = match max_idx {
    Some(m) => m.checked_add(1),
    None => Some(0),
  };

  match &mut def.kind {
    TypedDefKind::Function(tf) => {
      for e in &mut tf.body {
        fuse_pipelines_in_expr(e, ctx, &mut next_idx, stats);
      }
    }
    TypedDefKind::GlobalRef { init, .. } => {
      fuse_pipelines_in_expr(init, ctx, &mut next_idx, stats);
    }
    TypedDefKind::Const(init) => {
      fuse_pipelines_in_expr(init, ctx, &mut next_idx, stats);
    }
    TypedDefKind::ImplDef(impl_def) => {
      for (_, m_expr) in &mut impl_def.methods {
        fuse_pipelines_in_expr(m_expr, ctx, &mut next_idx, stats);
      }
    }
    TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
  }
}

fn record_max_idx(max: &mut Option<u16>, idx: u16) {
  *max = Some(match *max {
    Some(cur) => cur.max(idx),
    None => idx,
  });
}

pub(super) fn max_local_idx_in_def(def: &TypedDef) -> Option<u16> {
  let mut max = None;
  match &def.kind {
    TypedDefKind::Function(tf) => max_local_idx_in_fn(tf, &mut max),
    TypedDefKind::GlobalRef { init, .. } => max_local_idx_in_expr(init, &mut max),
    TypedDefKind::Const(init) => max_local_idx_in_expr(init, &mut max),
    TypedDefKind::ImplDef(impl_def) => {
      for (_, m_expr) in &impl_def.methods {
        max_local_idx_in_expr(m_expr, &mut max);
      }
    }
    TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
  }
  max
}

fn max_local_idx_in_fn(func: &TypedFn, max: &mut Option<u16>) {
  for p in &func.params {
    record_max_idx(max, p.idx);
  }
  if let Some(rest) = &func.rest_param {
    record_max_idx(max, rest.idx);
  }
  for e in &func.body {
    max_local_idx_in_expr(e, max);
  }
}

fn max_local_idx_in_expr(expr: &TypedExpr, max: &mut Option<u16>) {
  match &expr.kind {
    TypedExprKind::Local { idx, .. } => record_max_idx(max, *idx),
    TypedExprKind::Let { binding, init, body } => {
      record_max_idx(max, binding.idx);
      max_local_idx_in_expr(init, max);
      for e in body {
        max_local_idx_in_expr(e, max);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      max_local_idx_in_expr(cond, max);
      max_local_idx_in_expr(then_branch, max);
      max_local_idx_in_expr(else_branch, max);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        max_local_idx_in_expr(x, max);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      max_local_idx_in_expr(callee, max);
      for a in args {
        max_local_idx_in_expr(a, max);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      max_local_idx_in_expr(receiver, max);
      for a in args {
        max_local_idx_in_expr(a, max);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      max_local_idx_in_expr(trait_ref, max);
      max_local_idx_in_expr(receiver, max);
      for a in args {
        max_local_idx_in_expr(a, max);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        max_local_idx_in_expr(v, max);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      max_local_idx_in_expr(target, max);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      max_local_idx_in_expr(target, max);
      for u in updates {
        max_local_idx_in_expr(&u.value, max);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        max_local_idx_in_expr(k, max);
        max_local_idx_in_expr(v, max);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      max_local_idx_in_expr(scrutinee, max);
      for arm in arms {
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            record_max_idx(max, b.idx);
          }
        }
        max_local_idx_in_expr(&arm.body, max);
      }
    }
    TypedExprKind::Lambda(func) => max_local_idx_in_fn(func, max),
    TypedExprKind::ResetRef { target, value } => {
      max_local_idx_in_expr(target, max);
      max_local_idx_in_expr(value, max);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|c| max_local_idx_in_expr(c, max));
    }
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
  }
}

fn fuse_pipelines_in_expr(expr: &mut TypedExpr, ctx: &OptPurityContext, next_idx: &mut Option<u16>, stats: &mut TypedIrOptStats) {
  // Bottom-up: fuse children first.
  match &mut expr.kind {
    TypedExprKind::Let { init, body, .. } => {
      fuse_pipelines_in_expr(init, ctx, next_idx, stats);
      for e in body {
        fuse_pipelines_in_expr(e, ctx, next_idx, stats);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      fuse_pipelines_in_expr(cond, ctx, next_idx, stats);
      fuse_pipelines_in_expr(then_branch, ctx, next_idx, stats);
      fuse_pipelines_in_expr(else_branch, ctx, next_idx, stats);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        fuse_pipelines_in_expr(x, ctx, next_idx, stats);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      fuse_pipelines_in_expr(callee, ctx, next_idx, stats);
      for a in args {
        fuse_pipelines_in_expr(a, ctx, next_idx, stats);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      fuse_pipelines_in_expr(receiver, ctx, next_idx, stats);
      for a in args {
        fuse_pipelines_in_expr(a, ctx, next_idx, stats);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      fuse_pipelines_in_expr(trait_ref, ctx, next_idx, stats);
      fuse_pipelines_in_expr(receiver, ctx, next_idx, stats);
      for a in args {
        fuse_pipelines_in_expr(a, ctx, next_idx, stats);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        fuse_pipelines_in_expr(v, ctx, next_idx, stats);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      fuse_pipelines_in_expr(target, ctx, next_idx, stats);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      fuse_pipelines_in_expr(target, ctx, next_idx, stats);
      for u in updates {
        fuse_pipelines_in_expr(&mut u.value, ctx, next_idx, stats);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        fuse_pipelines_in_expr(k, ctx, next_idx, stats);
        fuse_pipelines_in_expr(v, ctx, next_idx, stats);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      fuse_pipelines_in_expr(scrutinee, ctx, next_idx, stats);
      for arm in arms {
        fuse_pipelines_in_expr(&mut arm.body, ctx, next_idx, stats);
      }
    }
    TypedExprKind::Lambda(func) => {
      for e in &mut func.body {
        fuse_pipelines_in_expr(e, ctx, next_idx, stats);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      fuse_pipelines_in_expr(target, ctx, next_idx, stats);
      fuse_pipelines_in_expr(value, ctx, next_idx, stats);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(&mut |c: &mut TypedExpr| {
        fuse_pipelines_in_expr(c, ctx, next_idx, stats);
      });
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }

  // Inline single-use pure `let`-bound `map`/`filter` producers directly into their
  // list HOF consumer so `let`-chained pipelines fuse just like nested calls.
  if matches!(expr.kind, TypedExprKind::Let { .. }) {
    try_inline_let_producer(expr, ctx, next_idx, stats);
  }

  // Repeatedly fuse at the current node so multi-stage pipelines like
  // `foldl(map(filter(xs, p), f), init, g)` collapse in one bottom-up pass.
  while try_fuse_once(expr, ctx, next_idx) {
    stats.fused_pipelines += 1;
  }
}

pub(super) fn count_local_uses_in_exprs(exprs: &[TypedExpr], target: &LocalKey) -> usize {
  exprs.iter().map(|e| count_local_uses_in_expr(e, target)).sum()
}

fn count_local_uses_in_expr(expr: &TypedExpr, target: &LocalKey) -> usize {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => 0,
    TypedExprKind::Local { sym, idx } => usize::from(*idx == target.0 && *sym == target.1),
    TypedExprKind::Let { binding, init, body } => {
      let in_init = count_local_uses_in_expr(init, target);
      if binding.idx == target.0 && binding.sym == target.1 {
        in_init
      } else {
        in_init + count_local_uses_in_exprs(body, target)
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      count_local_uses_in_expr(cond, target)
        + count_local_uses_in_expr(then_branch, target)
        + count_local_uses_in_expr(else_branch, target)
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => count_local_uses_in_exprs(xs, target),
    TypedExprKind::CallDynamic { callee, args } => count_local_uses_in_expr(callee, target) + count_local_uses_in_exprs(args, target),
    TypedExprKind::CallMethod { receiver, args, .. } => {
      count_local_uses_in_expr(receiver, target) + count_local_uses_in_exprs(args, target)
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      count_local_uses_in_expr(trait_ref, target) + count_local_uses_in_expr(receiver, target) + count_local_uses_in_exprs(args, target)
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().map(|(_, v)| count_local_uses_in_expr(v, target)).sum(),
    TypedExprKind::StructFieldGet { target: t, .. }
    | TypedExprKind::TupleNth { tuple: t, .. }
    | TypedExprKind::DynBox { value: t, .. }
    | TypedExprKind::AnyBox { value: t, .. }
    | TypedExprKind::AnyDowncast { boxed: t, .. } => count_local_uses_in_expr(t, target),
    TypedExprKind::StructFieldUpdate { target: t, updates } => {
      count_local_uses_in_expr(t, target) + updates.iter().map(|u| count_local_uses_in_expr(&u.value, target)).sum::<usize>()
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .map(|(k, v)| count_local_uses_in_expr(k, target) + count_local_uses_in_expr(v, target))
      .sum(),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      let mut total = count_local_uses_in_expr(scrutinee, target);
      for arm in arms {
        let shadowed = match &arm.pattern {
          TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.idx == target.0 && b.sym == target.1),
          TypedMatchPattern::Wildcard => false,
        };
        if !shadowed {
          total += count_local_uses_in_expr(&arm.body, target);
        }
      }
      total
    }
    TypedExprKind::Lambda(func) => {
      let shadowed = func
        .params
        .iter()
        .chain(func.rest_param.iter())
        .any(|p| p.idx == target.0 && p.sym == target.1);
      if shadowed {
        0
      } else {
        count_local_uses_in_exprs(&func.body, target)
      }
    }
    TypedExprKind::ResetRef { target: t, value } => count_local_uses_in_expr(t, target) + count_local_uses_in_expr(value, target),
    TypedExprKind::JsHostBoundary(op) => {
      let mut total = 0;
      op.for_each_child(|c| {
        total += count_local_uses_in_expr(c, target);
      });
      total
    }
  }
}

fn collect_free_locals_in_expr(expr: &TypedExpr, bound: &mut HashSet<LocalKey>, free: &mut HashSet<LocalKey>) {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Local { sym, idx } => {
      let key = (*idx, sym.clone());
      if !bound.contains(&key) {
        free.insert(key);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      collect_free_locals_in_expr(init, bound, free);
      let key = (binding.idx, binding.sym.clone());
      let inserted = bound.insert(key.clone());
      for e in body {
        collect_free_locals_in_expr(e, bound, free);
      }
      if inserted {
        bound.remove(&key);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_free_locals_in_expr(cond, bound, free);
      collect_free_locals_in_expr(then_branch, bound, free);
      collect_free_locals_in_expr(else_branch, bound, free);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        collect_free_locals_in_expr(x, bound, free);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_free_locals_in_expr(callee, bound, free);
      for a in args {
        collect_free_locals_in_expr(a, bound, free);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_free_locals_in_expr(receiver, bound, free);
      for a in args {
        collect_free_locals_in_expr(a, bound, free);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_free_locals_in_expr(trait_ref, bound, free);
      collect_free_locals_in_expr(receiver, bound, free);
      for a in args {
        collect_free_locals_in_expr(a, bound, free);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_free_locals_in_expr(v, bound, free);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      collect_free_locals_in_expr(target, bound, free);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_free_locals_in_expr(target, bound, free);
      for u in updates {
        collect_free_locals_in_expr(&u.value, bound, free);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_free_locals_in_expr(k, bound, free);
        collect_free_locals_in_expr(v, bound, free);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_free_locals_in_expr(scrutinee, bound, free);
      for arm in arms {
        let mut inserted = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let key = (b.idx, b.sym.clone());
            if bound.insert(key.clone()) {
              inserted.push(key);
            }
          }
        }
        collect_free_locals_in_expr(&arm.body, bound, free);
        for key in inserted {
          bound.remove(&key);
        }
      }
    }
    TypedExprKind::Lambda(func) => {
      let mut inserted = Vec::new();
      for p in func.params.iter().chain(func.rest_param.iter()) {
        let key = (p.idx, p.sym.clone());
        if bound.insert(key.clone()) {
          inserted.push(key);
        }
      }
      for e in &func.body {
        collect_free_locals_in_expr(e, bound, free);
      }
      for key in inserted {
        bound.remove(&key);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_free_locals_in_expr(target, bound, free);
      collect_free_locals_in_expr(value, bound, free);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|c| collect_free_locals_in_expr(c, bound, free));
    }
  }
}

/// Checks whether an expression directly performs an observable effect (`ResetRef`,
/// `JsHostBoundary`, `Opaque`, or an effectful lambda/core I/O call).
fn expr_has_direct_side_effect(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::ResetRef { .. } | TypedExprKind::JsHostBoundary(_) | TypedExprKind::Opaque(_) => true,
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => false,
    TypedExprKind::Lambda(func) => {
      !extract_fn_features(expr.ty.as_ref()).is_empty() || func.body.iter().any(expr_has_direct_side_effect)
    }
    TypedExprKind::Let { init, body, .. } => expr_has_direct_side_effect(init) || body.iter().any(expr_has_direct_side_effect),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_has_direct_side_effect(cond) || expr_has_direct_side_effect(then_branch) || expr_has_direct_side_effect(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().any(expr_has_direct_side_effect),
    TypedExprKind::CallProc { proc, args } => {
      matches!(
        proc,
        CalcitProc::Quit
          | CalcitProc::AtomDeref
          | CalcitProc::WriteFile
          | CalcitProc::ReadFile
          | CalcitProc::ReadDir
          | CalcitProc::NativeReadStdinText
          | CalcitProc::NativeReadStdinLine
          | CalcitProc::NativeWaitMs
          | CalcitProc::NativeSecureRandomBytes
          | CalcitProc::NativeFsReadDir
      ) || args.iter().any(expr_has_direct_side_effect)
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      (callee_ns.as_ref() == CORE_NS
        && matches!(
          callee_def.as_ref(),
          "println" | "eprintln" | "echo" | "quit!" | "raise" | "reset!" | "swap!"
        ))
        || args.iter().any(expr_has_direct_side_effect)
    }
    TypedExprKind::CallDynamic { callee, args } => expr_has_direct_side_effect(callee) || args.iter().any(expr_has_direct_side_effect),
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_has_direct_side_effect(receiver) || args.iter().any(expr_has_direct_side_effect)
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_has_direct_side_effect(trait_ref) || expr_has_direct_side_effect(receiver) || args.iter().any(expr_has_direct_side_effect)
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_has_direct_side_effect(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_has_direct_side_effect(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_has_direct_side_effect(target) || updates.iter().any(|u| expr_has_direct_side_effect(&u.value))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_has_direct_side_effect(k) || expr_has_direct_side_effect(v)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_has_direct_side_effect(scrutinee) || arms.iter().any(|a| expr_has_direct_side_effect(&a.body))
    }
  }
}

fn is_pure_list_src(expr: &TypedExpr, ctx: &OptPurityContext) -> bool {
  if is_pure_expr_with_impure_consts(expr, &ctx.pure_fns, &ctx.impure_consts) {
    return true;
  }
  if let Some((ListHofKind::Map | ListHofKind::Filter, src, cb)) = classify_list_hof(expr, ctx) {
    return extract_fn_features(cb.ty.as_ref()).is_empty() && !expr_has_direct_side_effect(cb) && is_pure_list_src(src, ctx);
  }
  false
}

/// Checks whether the single reference to `target` in `exprs` is in an unconditional,
/// single-execution position directly feeding a fusable `List<T>` HOF consumer, with
/// only provably pure total expressions evaluated beforehand and no shadowing of
/// `init_free_locals`. Returns `Some(crossed_any_expr)` when safe to inline.
fn find_single_use_hof_consumer_in_exprs(
  exprs: &[TypedExpr],
  target: &LocalKey,
  init_free_locals: &HashSet<LocalKey>,
  ctx: &OptPurityContext,
  crossed_any_expr: bool,
) -> Option<bool> {
  let pos = exprs.iter().position(|e| count_local_uses_in_expr(e, target) > 0)?;
  if !exprs[..pos]
    .iter()
    .all(|e| is_pure_expr_with_impure_consts(e, &ctx.pure_fns, &ctx.impure_consts))
  {
    return None;
  }
  let crossed = crossed_any_expr || pos > 0;
  find_single_use_hof_consumer_in_expr(&exprs[pos], target, init_free_locals, ctx, crossed)
}

fn find_single_use_hof_consumer_in_expr(
  expr: &TypedExpr,
  target: &LocalKey,
  init_free_locals: &HashSet<LocalKey>,
  ctx: &OptPurityContext,
  crossed_any_expr: bool,
) -> Option<bool> {
  if let Some((_, input_expr, _)) = classify_list_hof(expr, ctx)
    && matches!(&input_expr.kind, TypedExprKind::Local { sym, idx } if *idx == target.0 && *sym == target.1)
  {
    return Some(crossed_any_expr);
  }

  match &expr.kind {
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      find_single_use_hof_consumer_in_exprs(xs, target, init_free_locals, ctx, crossed_any_expr)
    }
    TypedExprKind::Let { binding, init, body } => {
      if count_local_uses_in_expr(init, target) == 1 {
        find_single_use_hof_consumer_in_expr(init, target, init_free_locals, ctx, crossed_any_expr)
      } else {
        if binding.idx == target.0 && binding.sym == target.1 {
          return None;
        }
        if !is_pure_expr_with_impure_consts(init, &ctx.pure_fns, &ctx.impure_consts) {
          return None;
        }
        if init_free_locals.iter().any(|(fi, fs)| *fi == binding.idx || fs == &binding.sym) {
          return None;
        }
        find_single_use_hof_consumer_in_exprs(body, target, init_free_locals, ctx, true)
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      if count_local_uses_in_expr(receiver, target) == 1 {
        find_single_use_hof_consumer_in_expr(receiver, target, init_free_locals, ctx, crossed_any_expr)
      } else {
        if !is_pure_expr_with_impure_consts(receiver, &ctx.pure_fns, &ctx.impure_consts) {
          return None;
        }
        find_single_use_hof_consumer_in_exprs(args, target, init_free_locals, ctx, true)
      }
    }
    TypedExprKind::If { cond, .. } => {
      if count_local_uses_in_expr(cond, target) == 1 {
        find_single_use_hof_consumer_in_expr(cond, target, init_free_locals, ctx, crossed_any_expr)
      } else {
        None
      }
    }
    TypedExprKind::Match { scrutinee, .. } => {
      if count_local_uses_in_expr(scrutinee, target) == 1 {
        find_single_use_hof_consumer_in_expr(scrutinee, target, init_free_locals, ctx, crossed_any_expr)
      } else {
        None
      }
    }
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      find_single_use_hof_consumer_in_expr(inner, target, init_free_locals, ctx, crossed_any_expr)
    }
    _ => None,
  }
}

fn inline_and_fuse_at_hof_consumer_in_exprs(
  exprs: &mut [TypedExpr],
  target: &LocalKey,
  producer: TypedExpr,
  ctx: &OptPurityContext,
  next_idx: &mut Option<u16>,
  stats: &mut TypedIrOptStats,
) -> bool {
  let Some(pos) = exprs.iter().position(|e| count_local_uses_in_expr(e, target) > 0) else {
    return false;
  };
  inline_and_fuse_at_hof_consumer_in_expr(&mut exprs[pos], target, producer, ctx, next_idx, stats)
}

fn inline_and_fuse_at_hof_consumer_in_expr(
  expr: &mut TypedExpr,
  target: &LocalKey,
  producer: TypedExpr,
  ctx: &OptPurityContext,
  next_idx: &mut Option<u16>,
  stats: &mut TypedIrOptStats,
) -> bool {
  if let Some((_, input_expr, _)) = classify_list_hof(expr, ctx)
    && matches!(&input_expr.kind, TypedExprKind::Local { sym, idx } if *idx == target.0 && *sym == target.1)
  {
    match &mut expr.kind {
      TypedExprKind::CallMethod { receiver, .. } => {
        **receiver = producer;
      }
      TypedExprKind::CallProc { args, .. } | TypedExprKind::CallDirect { args, .. } => {
        args[0] = producer;
      }
      _ => unreachable!("validated consumer HOF"),
    }
    while try_fuse_once(expr, ctx, next_idx) {
      stats.fused_pipelines += 1;
    }
    return true;
  }

  match &mut expr.kind {
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      inline_and_fuse_at_hof_consumer_in_exprs(xs, target, producer, ctx, next_idx, stats)
    }
    TypedExprKind::Let { init, body, .. } => {
      if count_local_uses_in_expr(init, target) == 1 {
        inline_and_fuse_at_hof_consumer_in_expr(init, target, producer, ctx, next_idx, stats)
      } else {
        inline_and_fuse_at_hof_consumer_in_exprs(body, target, producer, ctx, next_idx, stats)
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      if count_local_uses_in_expr(receiver, target) == 1 {
        inline_and_fuse_at_hof_consumer_in_expr(receiver, target, producer, ctx, next_idx, stats)
      } else {
        inline_and_fuse_at_hof_consumer_in_exprs(args, target, producer, ctx, next_idx, stats)
      }
    }
    TypedExprKind::If { cond, .. } => inline_and_fuse_at_hof_consumer_in_expr(cond, target, producer, ctx, next_idx, stats),
    TypedExprKind::Match { scrutinee, .. } => {
      inline_and_fuse_at_hof_consumer_in_expr(scrutinee, target, producer, ctx, next_idx, stats)
    }
    TypedExprKind::StructFieldGet { target: inner, .. }
    | TypedExprKind::TupleNth { tuple: inner, .. }
    | TypedExprKind::DynBox { value: inner, .. }
    | TypedExprKind::AnyBox { value: inner, .. }
    | TypedExprKind::AnyDowncast { boxed: inner, .. } => {
      inline_and_fuse_at_hof_consumer_in_expr(inner, target, producer, ctx, next_idx, stats)
    }
    _ => false,
  }
}

fn try_inline_let_producer(
  expr: &mut TypedExpr,
  ctx: &OptPurityContext,
  next_idx: &mut Option<u16>,
  stats: &mut TypedIrOptStats,
) -> bool {
  let TypedExprKind::Let { binding, init, body } = &expr.kind else {
    return false;
  };
  let Some((ListHofKind::Map | ListHofKind::Filter, src, cb)) = classify_list_hof(init, ctx) else {
    return false;
  };
  // Only inline pure `map` / `filter` producers (no `:io`, `:state`, `:js-ffi`, or direct side effects).
  if !extract_fn_features(cb.ty.as_ref()).is_empty() || expr_has_direct_side_effect(cb) {
    return false;
  }

  let target: LocalKey = (binding.idx, binding.sym.clone());
  if count_local_uses_in_exprs(body, &target) != 1 {
    return false;
  }

  let mut bound = HashSet::new();
  let mut init_free_locals = HashSet::new();
  collect_free_locals_in_expr(init, &mut bound, &mut init_free_locals);

  let Some(crossed_any_expr) = find_single_use_hof_consumer_in_exprs(body, &target, &init_free_locals, ctx, false) else {
    return false;
  };
  if crossed_any_expr && (!is_pure_list_src(src, ctx) || expr_has_direct_side_effect(src)) {
    return false;
  }

  let expr_ty = expr.ty.clone();
  let expr_loc = expr.location.clone();
  let TypedExprKind::Let { init, mut body, .. } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit)) else {
    unreachable!();
  };

  let inlined = inline_and_fuse_at_hof_consumer_in_exprs(&mut body, &target, *init, ctx, next_idx, stats);
  debug_assert!(inlined, "validated single-use HOF consumer must inline");
  *expr = stmts_to_expr(body, expr_ty, expr_loc);
  true
}

fn ty_blocks_fusion(ty: &CalcitTypeAnnotation) -> bool {
  if ty.contains_type_var() || ty.contains_dynamic() {
    return true;
  }
  let mut has_slot = false;
  ty.walk_components(&mut |node| {
    if matches!(node, CalcitTypeAnnotation::TypeSlot(_)) {
      has_slot = true;
      return false;
    }
    true
  });
  has_slot
}

fn extract_concrete_list_elem_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::List(elem) => (!ty_blocks_fusion(elem.as_ref())).then(|| elem.clone()),
    _ => None,
  }
}

fn typed_expr_has_direct_recur(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::Recur(_) => true,
    // Do not cross into nested Lambdas: their `Recur` targets the inner lambda.
    TypedExprKind::Lambda(_)
    | TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Let { init, body, .. } => typed_expr_has_direct_recur(init) || body.iter().any(typed_expr_has_direct_recur),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => typed_expr_has_direct_recur(cond) || typed_expr_has_direct_recur(then_branch) || typed_expr_has_direct_recur(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().any(typed_expr_has_direct_recur),
    TypedExprKind::CallDynamic { callee, args } => typed_expr_has_direct_recur(callee) || args.iter().any(typed_expr_has_direct_recur),
    TypedExprKind::CallMethod { receiver, args, .. } => {
      typed_expr_has_direct_recur(receiver) || args.iter().any(typed_expr_has_direct_recur)
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      typed_expr_has_direct_recur(trait_ref) || typed_expr_has_direct_recur(receiver) || args.iter().any(typed_expr_has_direct_recur)
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| typed_expr_has_direct_recur(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => typed_expr_has_direct_recur(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      typed_expr_has_direct_recur(target) || updates.iter().any(|u| typed_expr_has_direct_recur(&u.value))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| typed_expr_has_direct_recur(k) || typed_expr_has_direct_recur(v)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      typed_expr_has_direct_recur(scrutinee) || arms.iter().any(|a| typed_expr_has_direct_recur(&a.body))
    }
    TypedExprKind::ResetRef { target, value } => typed_expr_has_direct_recur(target) || typed_expr_has_direct_recur(value),
    TypedExprKind::JsHostBoundary(op) => {
      let mut found = false;
      op.for_each_child(|c| {
        if typed_expr_has_direct_recur(c) {
          found = true;
        }
      });
      found
    }
  }
}

fn is_fusable_lambda(expr: &TypedExpr, expected_arity: usize) -> bool {
  let TypedExprKind::Lambda(func) = &expr.kind else {
    return false;
  };
  if let CalcitTypeAnnotation::Fn(sig) = expr.ty.as_ref()
    && (!sig.generics.is_empty() || !sig.cases.is_empty())
  {
    return false;
  }
  !func.is_async
    && func.rest_param.is_none()
    && func.params.len() == expected_arity
    && !func.body.is_empty()
    && !ty_blocks_fusion(expr.ty.as_ref())
    && !ty_blocks_fusion(func.return_ty.as_ref())
    && !func.params.iter().any(|p| ty_blocks_fusion(p.ty.as_ref()))
    && !func.body.iter().any(typed_expr_has_direct_recur)
}

fn classify_list_hof<'a>(expr: &'a TypedExpr, ctx: &OptPurityContext) -> Option<(ListHofKind, &'a TypedExpr, &'a TypedExpr)> {
  if ty_blocks_fusion(expr.ty.as_ref()) {
    return None;
  }
  match &expr.kind {
    TypedExprKind::CallMethod { receiver, method, args } => {
      extract_concrete_list_elem_type(receiver.ty.as_ref())?;
      let clean = method.trim_start_matches('.').trim_start_matches(':');
      match clean {
        "map" if args.len() == 1 && is_fusable_lambda(&args[0], 1) => Some((ListHofKind::Map, receiver.as_ref(), &args[0])),
        "filter" if args.len() == 1 && is_fusable_lambda(&args[0], 1) => Some((ListHofKind::Filter, receiver.as_ref(), &args[0])),
        "foldl" | "fold" | "reduce"
          if args.len() == 2
            && !ty_blocks_fusion(args[0].ty.as_ref())
            && is_pure_expr_with_impure_consts(&args[0], &ctx.pure_fns, &ctx.impure_consts)
            && is_fusable_lambda(&args[1], 2) =>
        {
          Some((ListHofKind::Foldl, receiver.as_ref(), &args[1]))
        }
        _ => None,
      }
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeListFoldl,
      args,
    } if args.len() == 3 => {
      extract_concrete_list_elem_type(args[0].ty.as_ref())?;
      (!ty_blocks_fusion(args[1].ty.as_ref())
        && is_pure_expr_with_impure_consts(&args[1], &ctx.pure_fns, &ctx.impure_consts)
        && is_fusable_lambda(&args[2], 2))
      .then_some((ListHofKind::Foldl, &args[0], &args[2]))
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS => {
      let base_def = callee_def.split("$mono$").next().unwrap_or_else(|| callee_def.as_ref());
      match base_def {
        "&list:map" | "map" if args.len() == 2 => {
          extract_concrete_list_elem_type(args[0].ty.as_ref())?;
          is_fusable_lambda(&args[1], 1).then_some((ListHofKind::Map, &args[0], &args[1]))
        }
        "&list:filter" | "filter" if args.len() == 2 => {
          extract_concrete_list_elem_type(args[0].ty.as_ref())?;
          is_fusable_lambda(&args[1], 1).then_some((ListHofKind::Filter, &args[0], &args[1]))
        }
        "foldl" | "fold" | "reduce" | "&list:foldl" if args.len() == 3 => {
          extract_concrete_list_elem_type(args[0].ty.as_ref())?;
          (!ty_blocks_fusion(args[1].ty.as_ref())
            && is_pure_expr_with_impure_consts(&args[1], &ctx.pure_fns, &ctx.impure_consts)
            && is_fusable_lambda(&args[2], 2))
          .then_some((ListHofKind::Foldl, &args[0], &args[2]))
        }
        _ => None,
      }
    }
    _ => None,
  }
}

pub(super) fn can_allocate_indices(next_idx: Option<u16>, needed: u16) -> bool {
  let Some(start) = next_idx else {
    return false;
  };
  needed == 0 || start.checked_add(needed - 1).is_some()
}

fn alloc_fresh_param(orig: &TypedParam, ty: Arc<CalcitTypeAnnotation>, next_idx: &mut Option<u16>) -> TypedParam {
  let idx = next_idx.expect("pre-checked fresh local index availability");
  *next_idx = idx.checked_add(1);
  TypedParam {
    sym: Arc::from(format!("{}__sf_{idx}", orig.sym)),
    idx,
    ty,
  }
}

fn extract_fn_features(ty: &CalcitTypeAnnotation) -> HashSet<EdnTag> {
  match ty {
    CalcitTypeAnnotation::Fn(sig) => sig.features.as_ref().clone(),
    _ => HashSet::new(),
  }
}

fn make_fn_ty_with_features(
  params: Vec<Arc<CalcitTypeAnnotation>>,
  return_type: Arc<CalcitTypeAnnotation>,
  features: HashSet<EdnTag>,
) -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation::simple(
    vec![],
    params,
    None,
    return_type,
    features,
  ))))
}

pub(super) fn stmts_to_expr(
  stmts: Vec<TypedExpr>,
  fallback_ty: Arc<CalcitTypeAnnotation>,
  loc: Option<Arc<NodeLocation>>,
) -> TypedExpr {
  if stmts.len() == 1 {
    stmts.into_iter().next().expect("single statement")
  } else {
    let ty = stmts.last().map(|e| e.ty.clone()).unwrap_or(fallback_ty);
    TypedExpr {
      ty,
      kind: TypedExprKind::Do(stmts),
      location: loc,
    }
  }
}

/// Replaces free occurrences of `subs` local keys with their target [`TypedParam`] locals,
/// respecting lexical shadowing in `Let`, `Match` variant bindings, and nested `Lambda`s.
fn substitute_locals_in_expr(expr: &mut TypedExpr, subs: &HashMap<LocalKey, TypedParam>) {
  if subs.is_empty() {
    return;
  }
  match &mut expr.kind {
    TypedExprKind::Local { sym, idx } => {
      if let Some(target) = subs.get(&(*idx, sym.clone())) {
        *sym = target.sym.clone();
        *idx = target.idx;
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      substitute_locals_in_expr(init, subs);
      let key = (binding.idx, binding.sym.clone());
      if subs.contains_key(&key) {
        let mut filtered = subs.clone();
        filtered.remove(&key);
        for e in body {
          substitute_locals_in_expr(e, &filtered);
        }
      } else {
        for e in body {
          substitute_locals_in_expr(e, subs);
        }
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      substitute_locals_in_expr(cond, subs);
      substitute_locals_in_expr(then_branch, subs);
      substitute_locals_in_expr(else_branch, subs);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        substitute_locals_in_expr(x, subs);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      substitute_locals_in_expr(callee, subs);
      for a in args {
        substitute_locals_in_expr(a, subs);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      substitute_locals_in_expr(receiver, subs);
      for a in args {
        substitute_locals_in_expr(a, subs);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      substitute_locals_in_expr(trait_ref, subs);
      substitute_locals_in_expr(receiver, subs);
      for a in args {
        substitute_locals_in_expr(a, subs);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        substitute_locals_in_expr(v, subs);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      substitute_locals_in_expr(target, subs);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      substitute_locals_in_expr(target, subs);
      for u in updates {
        substitute_locals_in_expr(&mut u.value, subs);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        substitute_locals_in_expr(k, subs);
        substitute_locals_in_expr(v, subs);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      substitute_locals_in_expr(scrutinee, subs);
      for arm in arms {
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern
          && bindings.iter().any(|b| subs.contains_key(&(b.idx, b.sym.clone())))
        {
          let mut filtered = subs.clone();
          for b in bindings {
            filtered.remove(&(b.idx, b.sym.clone()));
          }
          substitute_locals_in_expr(&mut arm.body, &filtered);
        } else {
          substitute_locals_in_expr(&mut arm.body, subs);
        }
      }
    }
    TypedExprKind::Lambda(func) => {
      let shadowed_any = func
        .params
        .iter()
        .chain(func.rest_param.iter())
        .any(|p| subs.contains_key(&(p.idx, p.sym.clone())));
      if shadowed_any {
        let mut filtered = subs.clone();
        for p in func.params.iter().chain(func.rest_param.iter()) {
          filtered.remove(&(p.idx, p.sym.clone()));
        }
        for e in &mut func.body {
          substitute_locals_in_expr(e, &filtered);
        }
      } else {
        for e in &mut func.body {
          substitute_locals_in_expr(e, subs);
        }
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      substitute_locals_in_expr(target, subs);
      substitute_locals_in_expr(value, subs);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(&mut |c: &mut TypedExpr| {
        substitute_locals_in_expr(c, subs);
      });
    }
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
  }
}

/// Extracts `(xs, callback_lambda, callback_ty, callback_loc)` from an already-validated inner
/// `map` or `filter` `TypedExpr`.
fn take_inner_unary_hof(inner: TypedExpr) -> (TypedExpr, TypedFn, Arc<CalcitTypeAnnotation>, Option<Arc<NodeLocation>>) {
  match inner.kind {
    TypedExprKind::CallMethod { receiver, mut args, .. } => {
      let fn_expr = args.remove(0);
      let fn_ty = fn_expr.ty;
      let fn_loc = fn_expr.location;
      let TypedExprKind::Lambda(func) = fn_expr.kind else {
        unreachable!("validated inner lambda");
      };
      (*receiver, func, fn_ty, fn_loc)
    }
    TypedExprKind::CallDirect { mut args, .. } => {
      let fn_expr = args.remove(1);
      let xs = args.remove(0);
      let fn_ty = fn_expr.ty;
      let fn_loc = fn_expr.location;
      let TypedExprKind::Lambda(func) = fn_expr.kind else {
        unreachable!("validated inner lambda");
      };
      (xs, func, fn_ty, fn_loc)
    }
    _ => unreachable!("validated inner unary list HOF"),
  }
}

/// Extracts `(input_expr, init_expr_opt, callback_lambda_expr)` from an already-validated
/// outer `map`, `filter`, or `foldl` expression.
fn take_outer_hof(kind: TypedExprKind) -> (TypedExpr, Option<TypedExpr>, TypedExpr) {
  match kind {
    TypedExprKind::CallMethod { receiver, mut args, .. } => {
      if args.len() == 2 {
        let fn_expr = args.remove(1);
        let init_expr = args.remove(0);
        (*receiver, Some(init_expr), fn_expr)
      } else {
        let fn_expr = args.remove(0);
        (*receiver, None, fn_expr)
      }
    }
    TypedExprKind::CallProc { mut args, .. } => {
      let fn_expr = args.remove(2);
      let init_expr = args.remove(1);
      let input = args.remove(0);
      (input, Some(init_expr), fn_expr)
    }
    TypedExprKind::CallDirect { mut args, .. } => {
      if args.len() == 3 {
        let fn_expr = args.remove(2);
        let init_expr = args.remove(1);
        let input = args.remove(0);
        (input, Some(init_expr), fn_expr)
      } else {
        let fn_expr = args.remove(1);
        let input = args.remove(0);
        (input, None, fn_expr)
      }
    }
    _ => unreachable!("validated outer list HOF"),
  }
}

fn try_fuse_once(expr: &mut TypedExpr, ctx: &OptPurityContext, next_idx: &mut Option<u16>) -> bool {
  let Some((outer_kind, outer_input, outer_fn_ref)) = classify_list_hof(expr, ctx) else {
    return false;
  };
  let Some((inner_kind, _, inner_fn_ref)) = classify_list_hof(outer_input, ctx) else {
    return false;
  };

  let (rule, needed_indices) = match (outer_kind, inner_kind) {
    (ListHofKind::Map, ListHofKind::Map) => (FusionRule::MapMap, 2u16),
    (ListHofKind::Filter, ListHofKind::Filter) => (FusionRule::FilterFilter, 1u16),
    (ListHofKind::Foldl, ListHofKind::Map) => (FusionRule::FoldlMap, 3u16),
    (ListHofKind::Foldl, ListHofKind::Filter) => (FusionRule::FoldlFilter, 2u16),
    _ => return false,
  };

  // In filter-sharing rules (`FilterFilter`, `FoldlFilter`), `outer_fn`'s element param is
  // substituted directly with `inner_fn`'s fresh param `x_f`. Ensure their parameter types
  // agree so every `Local` reference inside `outer_fn.body` keeps exact CoreLint typing.
  if matches!(rule, FusionRule::FilterFilter | FusionRule::FoldlFilter)
    && let (TypedExprKind::Lambda(inner_l), TypedExprKind::Lambda(outer_l)) = (&inner_fn_ref.kind, &outer_fn_ref.kind)
  {
    let outer_elem_param = if rule == FusionRule::FilterFilter {
      &outer_l.params[0]
    } else {
      &outer_l.params[1]
    };
    if inner_l.params[0].ty != outer_elem_param.ty {
      return false;
    }
  }

  if !can_allocate_indices(*next_idx, needed_indices) {
    return false;
  }

  let old_kind = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit));
  let (inner_expr, init_expr_opt, outer_fn_expr) = take_outer_hof(old_kind);

  let inner_loc = inner_expr.location.clone();
  let (xs, mut inner_fn, inner_fn_ty, inner_fn_loc) = take_inner_unary_hof(inner_expr);
  let outer_fn_ty = outer_fn_expr.ty;
  let outer_fn_loc = outer_fn_expr.location;
  let TypedExprKind::Lambda(mut outer_fn) = outer_fn_expr.kind else {
    unreachable!("validated outer lambda");
  };

  let mut fused_features = extract_fn_features(inner_fn_ty.as_ref());
  fused_features.extend(extract_fn_features(outer_fn_ty.as_ref()));

  let fused_lambda = match rule {
    FusionRule::MapMap => {
      let x_orig = &inner_fn.params[0];
      let y_orig = &outer_fn.params[0];
      let x_ty = x_orig.ty.clone();
      let y_ty = y_orig.ty.clone();
      let ret_ty = outer_fn.return_ty.clone();

      let x_f = alloc_fresh_param(x_orig, x_ty, next_idx);
      let y_f = alloc_fresh_param(y_orig, y_ty, next_idx);

      let inner_subs = HashMap::from([((x_orig.idx, x_orig.sym.clone()), x_f.clone())]);
      for e in &mut inner_fn.body {
        substitute_locals_in_expr(e, &inner_subs);
      }
      let outer_subs = HashMap::from([((y_orig.idx, y_orig.sym.clone()), y_f.clone())]);
      for e in &mut outer_fn.body {
        substitute_locals_in_expr(e, &outer_subs);
      }

      let e1_expr = stmts_to_expr(inner_fn.body, inner_fn.return_ty.clone(), inner_fn_loc.or(inner_loc));
      let let_ty = outer_fn.body.last().map(|e| e.ty.clone()).unwrap_or_else(|| ret_ty.clone());
      let let_expr = TypedExpr {
        ty: let_ty,
        kind: TypedExprKind::Let {
          binding: y_f,
          init: Box::new(e1_expr),
          body: outer_fn.body,
        },
        location: outer_fn_loc.clone(),
      };
      let fused_fn = TypedFn {
        params: vec![x_f.clone()],
        rest_param: None,
        return_ty: ret_ty.clone(),
        body: vec![let_expr],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      };
      TypedExpr {
        ty: make_fn_ty_with_features(vec![x_f.ty], ret_ty, fused_features),
        kind: TypedExprKind::Lambda(fused_fn),
        location: outer_fn_loc,
      }
    }
    FusionRule::FilterFilter => {
      let x_orig = &inner_fn.params[0];
      let y_orig = &outer_fn.params[0];
      let x_ty = x_orig.ty.clone();
      let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);

      let x_f = alloc_fresh_param(x_orig, x_ty, next_idx);

      let inner_subs = HashMap::from([((x_orig.idx, x_orig.sym.clone()), x_f.clone())]);
      for e in &mut inner_fn.body {
        substitute_locals_in_expr(e, &inner_subs);
      }
      let outer_subs = HashMap::from([((y_orig.idx, y_orig.sym.clone()), x_f.clone())]);
      for e in &mut outer_fn.body {
        substitute_locals_in_expr(e, &outer_subs);
      }

      let p1_expr = stmts_to_expr(inner_fn.body, bool_ty.clone(), inner_fn_loc.or(inner_loc));
      let p2_expr = stmts_to_expr(outer_fn.body, bool_ty.clone(), outer_fn_loc.clone());
      let false_expr = TypedExpr {
        ty: bool_ty.clone(),
        kind: TypedExprKind::Literal(TypedLiteral::Bool(false)),
        location: None,
      };
      let if_expr = TypedExpr {
        ty: bool_ty.clone(),
        kind: TypedExprKind::If {
          cond: Box::new(p1_expr),
          then_branch: Box::new(p2_expr),
          else_branch: Box::new(false_expr),
        },
        location: outer_fn_loc.clone(),
      };
      let fused_fn = TypedFn {
        params: vec![x_f.clone()],
        rest_param: None,
        return_ty: bool_ty.clone(),
        body: vec![if_expr],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      };
      TypedExpr {
        ty: make_fn_ty_with_features(vec![x_f.ty], bool_ty, fused_features),
        kind: TypedExprKind::Lambda(fused_fn),
        location: outer_fn_loc,
      }
    }
    FusionRule::FoldlMap => {
      let x_orig = &inner_fn.params[0];
      let acc_orig = &outer_fn.params[0];
      let y_orig = &outer_fn.params[1];

      let x_ty = x_orig.ty.clone();
      let y_ty = y_orig.ty.clone();
      let acc_ty = acc_orig.ty.clone();
      let ret_ty = outer_fn.return_ty.clone();

      let acc_f = alloc_fresh_param(acc_orig, acc_ty, next_idx);
      let x_f = alloc_fresh_param(x_orig, x_ty, next_idx);
      let y_f = alloc_fresh_param(y_orig, y_ty, next_idx);

      let inner_subs = HashMap::from([((x_orig.idx, x_orig.sym.clone()), x_f.clone())]);
      for e in &mut inner_fn.body {
        substitute_locals_in_expr(e, &inner_subs);
      }
      let outer_subs = HashMap::from([
        ((acc_orig.idx, acc_orig.sym.clone()), acc_f.clone()),
        ((y_orig.idx, y_orig.sym.clone()), y_f.clone()),
      ]);
      for e in &mut outer_fn.body {
        substitute_locals_in_expr(e, &outer_subs);
      }

      let e1_expr = stmts_to_expr(inner_fn.body, inner_fn.return_ty.clone(), inner_fn_loc.or(inner_loc));
      let let_ty = outer_fn.body.last().map(|e| e.ty.clone()).unwrap_or_else(|| ret_ty.clone());
      let let_expr = TypedExpr {
        ty: let_ty,
        kind: TypedExprKind::Let {
          binding: y_f,
          init: Box::new(e1_expr),
          body: outer_fn.body,
        },
        location: outer_fn_loc.clone(),
      };
      let fused_fn = TypedFn {
        params: vec![acc_f.clone(), x_f.clone()],
        rest_param: None,
        return_ty: ret_ty.clone(),
        body: vec![let_expr],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      };
      TypedExpr {
        ty: make_fn_ty_with_features(vec![acc_f.ty, x_f.ty], ret_ty, fused_features),
        kind: TypedExprKind::Lambda(fused_fn),
        location: outer_fn_loc,
      }
    }
    FusionRule::FoldlFilter => {
      let x_orig = &inner_fn.params[0];
      let acc_orig = &outer_fn.params[0];
      let y_orig = &outer_fn.params[1];

      let x_ty = x_orig.ty.clone();
      let acc_ty = acc_orig.ty.clone();
      let ret_ty = if matches!(outer_fn.return_ty.as_ref(), CalcitTypeAnnotation::Never) {
        acc_ty.clone()
      } else {
        outer_fn.return_ty.clone()
      };
      let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);

      let acc_f = alloc_fresh_param(acc_orig, acc_ty, next_idx);
      let x_f = alloc_fresh_param(x_orig, x_ty, next_idx);

      let inner_subs = HashMap::from([((x_orig.idx, x_orig.sym.clone()), x_f.clone())]);
      for e in &mut inner_fn.body {
        substitute_locals_in_expr(e, &inner_subs);
      }
      let outer_subs = HashMap::from([
        ((acc_orig.idx, acc_orig.sym.clone()), acc_f.clone()),
        ((y_orig.idx, y_orig.sym.clone()), x_f.clone()),
      ]);
      for e in &mut outer_fn.body {
        substitute_locals_in_expr(e, &outer_subs);
      }

      let pred_expr = stmts_to_expr(inner_fn.body, bool_ty, inner_fn_loc.or(inner_loc));
      let step_expr = stmts_to_expr(outer_fn.body, outer_fn.return_ty.clone(), outer_fn_loc.clone());
      let acc_local = TypedExpr {
        ty: acc_f.ty.clone(),
        kind: TypedExprKind::Local {
          sym: acc_f.sym.clone(),
          idx: acc_f.idx,
        },
        location: None,
      };
      let if_expr = TypedExpr {
        ty: ret_ty.clone(),
        kind: TypedExprKind::If {
          cond: Box::new(pred_expr),
          then_branch: Box::new(step_expr),
          else_branch: Box::new(acc_local),
        },
        location: outer_fn_loc.clone(),
      };
      let fused_fn = TypedFn {
        params: vec![acc_f.clone(), x_f.clone()],
        rest_param: None,
        return_ty: ret_ty.clone(),
        body: vec![if_expr],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      };
      TypedExpr {
        ty: make_fn_ty_with_features(vec![acc_f.ty, x_f.ty], ret_ty, fused_features),
        kind: TypedExprKind::Lambda(fused_fn),
        location: outer_fn_loc,
      }
    }
  };

  // Emit canonical Core IR forms so monomorphized `calcit.core/fold$mono$...` wrappers
  // never retain stale intermediate-element parameter signatures after fusion.
  expr.kind = match rule {
    FusionRule::MapMap => TypedExprKind::CallMethod {
      receiver: Box::new(xs),
      method: Arc::from("map"),
      args: vec![fused_lambda],
    },
    FusionRule::FilterFilter => TypedExprKind::CallMethod {
      receiver: Box::new(xs),
      method: Arc::from("filter"),
      args: vec![fused_lambda],
    },
    FusionRule::FoldlMap | FusionRule::FoldlFilter => TypedExprKind::CallProc {
      proc: CalcitProc::NativeListFoldl,
      args: vec![xs, init_expr_opt.expect("foldl init expr"), fused_lambda],
    },
  };
  true
}
