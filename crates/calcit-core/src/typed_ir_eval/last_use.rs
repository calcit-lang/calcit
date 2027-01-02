//! Conservative backward liveness and last-use analysis for Native `TypedIrEvaluator`.
//!
//! Identifies `TypedExprKind::Local` AST nodes (by `*const TypedExpr as usize` address within
//! the immutable `&TypedProgram`) that are provably dead on every subsequent execution path,
//! including across `If` / `Match` branches, `Lambda` captures, `&try-catch` handlers, and
//! `Recur` loops.
//!
//! When a `Local` node is in the returned set, `TypedIrEvaluator` may move the value out of its
//! slot via `std::mem::replace(&mut slot.value, Calcit::Nil)` instead of cloning it. This keeps
//! `Arc::strong_count == 1` inside `recur` loops so `Arc::get_mut` / `rpds::*_mut` can reuse
//! `List`, `Map`, `Set`, and `Struct` storage in place with 100% immutable surface semantics.

use std::collections::HashSet;

use foldhash::fast::FixedState;

use crate::calcit::CORE_NS;
use crate::typed_ir::{TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedMatchPattern, TypedProgram};

type IdxSet = HashSet<u16, FixedState>;

/// Analyze every top-level `TypedFn` in `program` and return the set of `TypedExpr` pointer
/// addresses (`expr as *const TypedExpr as usize`) corresponding to provably last-use `Local` reads.
pub(super) fn analyze_program_last_uses(program: &TypedProgram) -> HashSet<usize, FixedState> {
  let mut last_uses: HashSet<usize, FixedState> = HashSet::with_hasher(FixedState::default());
  for module in program.modules.values() {
    for def in module.defs.values() {
      if let TypedDefKind::Function(func) = &def.kind {
        analyze_top_level_fn(func, &mut last_uses);
      }
    }
  }
  last_uses
}

fn collect_fn_params(func: &TypedFn) -> Vec<u16> {
  let mut params = Vec::with_capacity(func.params.len() + usize::from(func.rest_param.is_some()));
  for p in &func.params {
    params.push(p.idx);
  }
  if let Some(rest) = &func.rest_param {
    params.push(rest.idx);
  }
  params
}

fn analyze_top_level_fn(func: &TypedFn, last_uses: &mut HashSet<usize, FixedState>) {
  let param_idxs = collect_fn_params(func);
  let mut recur_live = IdxSet::with_hasher(FixedState::default());
  collect_body_free_reads(&func.body, &mut recur_live);
  for p in &param_idxs {
    recur_live.remove(p);
  }
  let mut live = IdxSet::with_hasher(FixedState::default());
  analyze_body(&func.body, &mut live, Some(&recur_live), last_uses);
}

fn analyze_body(body: &[TypedExpr], live: &mut IdxSet, recur_live: Option<&IdxSet>, last_uses: &mut HashSet<usize, FixedState>) {
  for expr in body.iter().rev() {
    analyze_expr(expr, live, recur_live, last_uses);
  }
}

fn analyze_expr(expr: &TypedExpr, live: &mut IdxSet, recur_live: Option<&IdxSet>, last_uses: &mut HashSet<usize, FixedState>) {
  match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::JsHostBoundary(_)
    | TypedExprKind::Opaque(_) => {}

    TypedExprKind::Local { idx, .. } => {
      if !live.contains(idx) {
        last_uses.insert(expr as *const TypedExpr as usize);
      }
      live.insert(*idx);
    }

    TypedExprKind::Let { binding, init, body } => {
      let outer_was_live = live.remove(&binding.idx);
      analyze_body(body, live, recur_live, last_uses);
      live.remove(&binding.idx);
      if outer_was_live {
        live.insert(binding.idx);
      }
      analyze_expr(init, live, recur_live, last_uses);
    }

    TypedExprKind::Do(items) => {
      analyze_body(items, live, recur_live, last_uses);
    }

    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      let mut live_then = live.clone();
      analyze_expr(then_branch, &mut live_then, recur_live, last_uses);
      let mut live_else = live.clone();
      analyze_expr(else_branch, &mut live_else, recur_live, last_uses);
      *live = live_then;
      live.extend(live_else);
      analyze_expr(cond, live, recur_live, last_uses);
    }

    TypedExprKind::Match { scrutinee, arms, .. } => {
      if !arms.is_empty() {
        let mut joined = IdxSet::with_hasher(FixedState::default());
        for arm in arms {
          let mut arm_live = live.clone();
          match &arm.pattern {
            TypedMatchPattern::Wildcard => {
              analyze_expr(&arm.body, &mut arm_live, recur_live, last_uses);
            }
            TypedMatchPattern::Variant { bindings, .. } => {
              let saved: Vec<(u16, bool)> = bindings.iter().map(|b| (b.idx, arm_live.remove(&b.idx))).collect();
              analyze_expr(&arm.body, &mut arm_live, recur_live, last_uses);
              for (idx, was_live) in saved.into_iter().rev() {
                arm_live.remove(&idx);
                if was_live {
                  arm_live.insert(idx);
                }
              }
            }
          }
          joined.extend(arm_live);
        }
        *live = joined;
      }
      analyze_expr(scrutinee, live, recur_live, last_uses);
    }

    TypedExprKind::Recur(args) => {
      live.clear();
      if let Some(rl) = recur_live {
        live.extend(rl.iter().copied());
      }
      for arg in args.iter().rev() {
        analyze_expr(arg, live, recur_live, last_uses);
      }
    }

    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&try-catch" && args.len() == 2 {
        // If the `try` body fails at any point, the `catch` handler runs, so everything live in
        // `handler` must stay live throughout `try` (and across any `recur` inside it).
        let mut handler_live = live.clone();
        analyze_expr(&args[1], &mut handler_live, recur_live, last_uses);
        live.extend(handler_live.iter().copied());
        let mut try_recur_live = recur_live.cloned().unwrap_or_else(|| IdxSet::with_hasher(FixedState::default()));
        try_recur_live.extend(handler_live);
        if let TypedExprKind::Lambda(body_fn) = &args[0].kind
          && body_fn.params.is_empty()
          && body_fn.rest_param.is_none()
        {
          analyze_body(&body_fn.body, live, Some(&try_recur_live), last_uses);
        } else {
          analyze_expr(&args[0], live, Some(&try_recur_live), last_uses);
        }
        return;
      }
      for arg in args.iter().rev() {
        analyze_expr(arg, live, recur_live, last_uses);
      }
    }

    TypedExprKind::CallProc { args, .. } => {
      for arg in args.iter().rev() {
        analyze_expr(arg, live, recur_live, last_uses);
      }
    }

    TypedExprKind::CallDynamic { callee, args } => {
      if let TypedExprKind::Lambda(func) = &callee.kind {
        // Immediately-invoked inline Lambda (including lowered `loop`/`recur`):
        // executes directly in the caller's frame with `func.params` shadowing any colliding locals.
        let param_idxs = collect_fn_params(func);
        let saved: Vec<(u16, bool)> = param_idxs.iter().map(|&idx| (idx, live.remove(&idx))).collect();
        let mut inner_recur_live = live.clone();
        collect_body_free_reads(&func.body, &mut inner_recur_live);
        for &p in &param_idxs {
          inner_recur_live.remove(&p);
        }
        analyze_body(&func.body, live, Some(&inner_recur_live), last_uses);
        for (idx, was_live) in saved.into_iter().rev() {
          live.remove(&idx);
          if was_live {
            live.insert(idx);
          }
        }
        for arg in args.iter().rev() {
          analyze_expr(arg, live, recur_live, last_uses);
        }
      } else {
        for arg in args.iter().rev() {
          analyze_expr(arg, live, recur_live, last_uses);
        }
        analyze_expr(callee, live, recur_live, last_uses);
      }
    }

    TypedExprKind::CallMethod { receiver, args, .. } => {
      for arg in args.iter().rev() {
        analyze_expr(arg, live, recur_live, last_uses);
      }
      analyze_expr(receiver, live, recur_live, last_uses);
    }

    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      receiver,
      args,
      ..
    } => {
      for arg in args.iter().rev() {
        analyze_expr(arg, live, recur_live, last_uses);
      }
      analyze_expr(receiver, live, recur_live, last_uses);
      if trait_def.is_none() {
        analyze_expr(trait_ref, live, recur_live, last_uses);
      }
    }

    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, field_expr) in fields.iter().rev() {
        analyze_expr(field_expr, live, recur_live, last_uses);
      }
    }

    TypedExprKind::StructFieldGet { target, .. } => {
      analyze_expr(target, live, recur_live, last_uses);
    }

    TypedExprKind::StructFieldUpdate { target, updates } => {
      for upd in updates.iter().rev() {
        analyze_expr(&upd.value, live, recur_live, last_uses);
      }
      analyze_expr(target, live, recur_live, last_uses);
    }

    TypedExprKind::EnumConstruct { payloads, .. } => {
      for payload in payloads.iter().rev() {
        analyze_expr(payload, live, recur_live, last_uses);
      }
    }

    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. } => {
      for elem in elements.iter().rev() {
        analyze_expr(elem, live, recur_live, last_uses);
      }
    }

    TypedExprKind::TupleNth { tuple, .. } => {
      analyze_expr(tuple, live, recur_live, last_uses);
    }

    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries.iter().rev() {
        analyze_expr(v, live, recur_live, last_uses);
        analyze_expr(k, live, recur_live, last_uses);
      }
    }

    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      analyze_expr(value, live, recur_live, last_uses);
    }

    TypedExprKind::AnyDowncast { boxed, .. } => {
      analyze_expr(boxed, live, recur_live, last_uses);
    }

    TypedExprKind::ResetRef { target, value } => {
      analyze_expr(value, live, recur_live, last_uses);
      analyze_expr(target, live, recur_live, last_uses);
    }

    TypedExprKind::Lambda(func) => {
      // Escaping closure: do not mark last-uses inside `func.body`, and keep every variable
      // free-read by `func.body` live so it is never moved before closure capture.
      let mut free = IdxSet::with_hasher(FixedState::default());
      collect_body_free_reads(&func.body, &mut free);
      for p in &func.params {
        free.remove(&p.idx);
      }
      if let Some(rest) = &func.rest_param {
        free.remove(&rest.idx);
      }
      live.extend(free);
    }
  }
}

fn collect_body_free_reads(body: &[TypedExpr], out: &mut IdxSet) {
  for expr in body {
    collect_expr_free_reads(expr, out);
  }
}

fn collect_expr_free_reads(expr: &TypedExpr, out: &mut IdxSet) {
  match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::JsHostBoundary(_)
    | TypedExprKind::Opaque(_) => {}

    TypedExprKind::Local { idx, .. } => {
      out.insert(*idx);
    }

    TypedExprKind::Let { binding, init, body } => {
      let already_in_out = out.contains(&binding.idx);
      collect_body_free_reads(body, out);
      if !already_in_out {
        out.remove(&binding.idx);
      }
      collect_expr_free_reads(init, out);
    }

    TypedExprKind::Do(items) => {
      collect_body_free_reads(items, out);
    }

    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_expr_free_reads(cond, out);
      collect_expr_free_reads(then_branch, out);
      collect_expr_free_reads(else_branch, out);
    }

    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_expr_free_reads(scrutinee, out);
      for arm in arms {
        match &arm.pattern {
          TypedMatchPattern::Wildcard => collect_expr_free_reads(&arm.body, out),
          TypedMatchPattern::Variant { bindings, .. } => {
            let already: Vec<(u16, bool)> = bindings.iter().map(|b| (b.idx, out.contains(&b.idx))).collect();
            collect_expr_free_reads(&arm.body, out);
            for (idx, was_in) in already {
              if !was_in {
                out.remove(&idx);
              }
            }
          }
        }
      }
    }

    TypedExprKind::Recur(args)
    | TypedExprKind::CallDirect { args, .. }
    | TypedExprKind::CallProc { args, .. }
    | TypedExprKind::EnumConstruct { payloads: args, .. }
    | TypedExprKind::ListLiteral { elements: args, .. }
    | TypedExprKind::TupleLiteral { elements: args }
    | TypedExprKind::SetLiteral { elements: args, .. } => {
      for arg in args {
        collect_expr_free_reads(arg, out);
      }
    }

    TypedExprKind::CallDynamic { callee, args } => {
      collect_expr_free_reads(callee, out);
      for arg in args {
        collect_expr_free_reads(arg, out);
      }
    }

    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_expr_free_reads(receiver, out);
      for arg in args {
        collect_expr_free_reads(arg, out);
      }
    }

    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      receiver,
      args,
      ..
    } => {
      if trait_def.is_none() {
        collect_expr_free_reads(trait_ref, out);
      }
      collect_expr_free_reads(receiver, out);
      for arg in args {
        collect_expr_free_reads(arg, out);
      }
    }

    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, field_expr) in fields {
        collect_expr_free_reads(field_expr, out);
      }
    }

    TypedExprKind::StructFieldGet { target, .. } => {
      collect_expr_free_reads(target, out);
    }

    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_expr_free_reads(target, out);
      for upd in updates {
        collect_expr_free_reads(&upd.value, out);
      }
    }

    TypedExprKind::TupleNth { tuple, .. } => {
      collect_expr_free_reads(tuple, out);
    }

    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_expr_free_reads(k, out);
        collect_expr_free_reads(v, out);
      }
    }

    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => {
      collect_expr_free_reads(value, out);
    }

    TypedExprKind::AnyDowncast { boxed, .. } => {
      collect_expr_free_reads(boxed, out);
    }

    TypedExprKind::ResetRef { target, value } => {
      collect_expr_free_reads(target, out);
      collect_expr_free_reads(value, out);
    }

    TypedExprKind::Lambda(func) => {
      let param_idxs = collect_fn_params(func);
      let already: Vec<(u16, bool)> = param_idxs.iter().map(|&idx| (idx, out.contains(&idx))).collect();
      collect_body_free_reads(&func.body, out);
      for (idx, was_in) in already {
        if !was_in {
          out.remove(&idx);
        }
      }
    }
  }
}
