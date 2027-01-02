//! Conservative small pure helper inlining for [`TypedProgram`].
//!
//! Inlines small (`<= 16` AST nodes), non-recursive, zero-effect
//! (`TypedEffects::default()`), non-variadic, non-async, same-module
//! `CallDirect` helpers whose bodies contain no `Recur`, `Lambda`, `Opaque`,
//! `ResetRef`, or `JsHostBoundary`:
//!
//! - Only inlines when either all arguments are provably pure/total or every
//!   parameter is used at most once in the callee body.
//! - Preserves strict left-to-right argument evaluation order and zero
//!   duplicate evaluation: atomic arguments (`Literal` / `Local`) substitute
//!   directly, while any call with non-atomic arguments binds every argument
//!   in strict LTR order via fresh `Let` bindings before evaluating the
//!   alpha-renamed callee body.
//! - Never deletes or modifies exported or non-exported top-level definitions;
//!   inlining happens strictly at call sites.
//! - Alpha-renames all callee parameters and internal `Let`/`Match` bindings
//!   to fresh `TypedParam.idx` values above `max_local_idx_in_def` so CoreLint,
//!   JS, Native, and WASM invariants are preserved.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::CalcitTypeAnnotation;
use crate::typed_ir::{
  TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedMatchPattern,
  TypedParam, TypedProgram,
};

use super::stream_fusion::{LocalKey, can_allocate_indices, count_local_uses_in_exprs, max_local_idx_in_def, stmts_to_expr};
use super::{OptPurityContext, TypedIrOptStats, is_propagatable_literal, is_pure_expr_with_impure_consts};

/// Maximum AST node count for a helper body to be eligible for inlining.
const MAX_INLINE_AST_NODES: usize = 16;

/// Maximum number of call sites inlined into a single definition per pass to
/// prevent exponential AST growth on nested helper chains.
const MAX_INLINES_PER_DEF: usize = 32;

struct InlineCandidate {
  params: Vec<TypedParam>,
  return_ty: Arc<CalcitTypeAnnotation>,
  body: Vec<TypedExpr>,
  param_use_counts: Vec<usize>,
  internal_binding_count: usize,
}

enum InlineSubst {
  Local(TypedParam),
  Expr(TypedExpr),
}

/// Inline eligible small pure same-module `CallDirect` helpers across `program`.
pub(super) fn inline_small_pure_helpers(program: &mut TypedProgram, ctx: &OptPurityContext, stats: &mut TypedIrOptStats) {
  let candidates = collect_inline_candidates(program, ctx);
  if candidates.is_empty() {
    return;
  }

  for (ns, module) in &mut program.modules {
    for (def_name, def) in &mut module.defs {
      let mut next_idx: Option<u16> = match max_local_idx_in_def(def) {
        Some(m) => m.checked_add(1),
        None => Some(0),
      };
      let mut remaining_budget = MAX_INLINES_PER_DEF;
      inline_in_def(ns, def_name, def, &candidates, ctx, &mut next_idx, &mut remaining_budget, stats);
    }
  }
}

fn collect_inline_candidates(program: &TypedProgram, ctx: &OptPurityContext) -> HashMap<(Arc<str>, Arc<str>), InlineCandidate> {
  // Collect top-level functions directly bound as `defimpl` method targets so
  // devirtualized trait/method calls keep their expected direct target call.
  let mut impl_method_targets: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  for module in program.modules.values() {
    for def in module.defs.values() {
      if let TypedDefKind::ImplDef(impl_def) = &def.kind {
        for (_, method_expr) in &impl_def.methods {
          if let TypedExprKind::GlobalRef { ns, def, .. } = &method_expr.kind {
            impl_method_targets.insert((ns.clone(), def.clone()));
          }
        }
      }
    }
  }

  let mut candidates = HashMap::new();

  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if impl_method_targets.contains(&(ns.clone(), def_name.clone())) {
        continue;
      }
      if !is_eligible_inline_def(ns, def_name, def, program, ctx) {
        continue;
      }
      let TypedDefKind::Function(func) = &def.kind else {
        continue;
      };
      let param_use_counts = func
        .params
        .iter()
        .map(|p| count_local_uses_in_exprs(&func.body, &(p.idx, p.sym.clone())))
        .collect();
      let internal_binding_count = count_internal_bindings_in_exprs(&func.body);

      candidates.insert(
        (ns.clone(), def_name.clone()),
        InlineCandidate {
          params: func.params.clone(),
          return_ty: func.return_ty.clone(),
          body: func.body.clone(),
          param_use_counts,
          internal_binding_count,
        },
      );
    }
  }

  candidates
}

fn is_eligible_inline_def(ns: &Arc<str>, def_name: &Arc<str>, def: &TypedDef, program: &TypedProgram, ctx: &OptPurityContext) -> bool {
  if def.effects != TypedEffects::default() {
    return false;
  }
  // Preserve synthetic `:impl-` callables synthesized by trait/method devirtualization.
  if def_name.contains(":impl-") {
    return false;
  }
  // Require transitive purity/totality so helpers that call unannotated impure
  // defs (e.g. `log!` / `reset!` in test fixtures) are never inlined.
  if !ctx.pure_fns.contains(&(ns.clone(), def_name.clone())) {
    return false;
  }
  let TypedDefKind::Function(func) = &def.kind else {
    return false;
  };
  if func.export_kind != TypedExportKind::Normal || func.is_async || func.rest_param.is_some() || func.body.is_empty() {
    return false;
  }
  if let CalcitTypeAnnotation::Fn(sig) = def.schema.as_ref()
    && (!sig.generics.is_empty() || !sig.cases.is_empty() || !sig.features.is_empty())
  {
    return false;
  }
  if ty_blocks_inline(func.return_ty.as_ref()) || func.params.iter().any(|p| ty_blocks_inline(p.ty.as_ref())) {
    return false;
  }
  // Ensure the final body expression's type matches `return_ty` so substituting
  // the body at a call site preserves exact CoreLint / WASM / JS typing.
  if func.body.last().is_none_or(|last| last.ty != func.return_ty) {
    return false;
  }
  if count_ast_nodes_in_exprs(&func.body) > MAX_INLINE_AST_NODES {
    return false;
  }
  if exprs_contain_inline_blocker(&func.body) {
    return false;
  }
  if is_def_recursive_in_module(ns, def_name, program) {
    return false;
  }
  true
}

fn ty_blocks_inline(ty: &CalcitTypeAnnotation) -> bool {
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

fn is_def_recursive_in_module(ns: &Arc<str>, target_def: &Arc<str>, program: &TypedProgram) -> bool {
  let Some(module) = program.modules.get(ns) else {
    return false;
  };
  let mut visited: HashSet<Arc<str>> = HashSet::new();
  let mut stack: Vec<Arc<str>> = vec![target_def.clone()];

  while let Some(current) = stack.pop() {
    let Some(def) = module.defs.get(&current) else {
      continue;
    };
    let mut direct_callees: Vec<Arc<str>> = Vec::new();
    match &def.kind {
      TypedDefKind::Function(func) => {
        for e in &func.body {
          collect_same_module_direct_calls(e, ns, &mut direct_callees);
        }
      }
      TypedDefKind::GlobalRef { init, .. } => {
        collect_same_module_direct_calls(init, ns, &mut direct_callees);
      }
      TypedDefKind::Const(init) => {
        collect_same_module_direct_calls(init, ns, &mut direct_callees);
      }
      TypedDefKind::ImplDef(impl_def) => {
        for (_, m) in &impl_def.methods {
          collect_same_module_direct_calls(m, ns, &mut direct_callees);
        }
      }
      TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
    }

    for callee in direct_callees {
      if callee == *target_def {
        return true;
      }
      if visited.insert(callee.clone()) {
        stack.push(callee);
      }
    }
  }

  false
}

fn collect_same_module_direct_calls(expr: &TypedExpr, module_ns: &Arc<str>, out: &mut Vec<Arc<str>>) {
  match &expr.kind {
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns == module_ns {
        out.push(callee_def.clone());
      }
      for a in args {
        collect_same_module_direct_calls(a, module_ns, out);
      }
    }
    TypedExprKind::Let { init, body, .. } => {
      collect_same_module_direct_calls(init, module_ns, out);
      for e in body {
        collect_same_module_direct_calls(e, module_ns, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_same_module_direct_calls(cond, module_ns, out);
      collect_same_module_direct_calls(then_branch, module_ns, out);
      collect_same_module_direct_calls(else_branch, module_ns, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
      for x in xs {
        collect_same_module_direct_calls(x, module_ns, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_same_module_direct_calls(callee, module_ns, out);
      for a in args {
        collect_same_module_direct_calls(a, module_ns, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_same_module_direct_calls(receiver, module_ns, out);
      for a in args {
        collect_same_module_direct_calls(a, module_ns, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_same_module_direct_calls(trait_ref, module_ns, out);
      collect_same_module_direct_calls(receiver, module_ns, out);
      for a in args {
        collect_same_module_direct_calls(a, module_ns, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_same_module_direct_calls(v, module_ns, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      collect_same_module_direct_calls(target, module_ns, out);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_same_module_direct_calls(target, module_ns, out);
      for u in updates {
        collect_same_module_direct_calls(&u.value, module_ns, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_same_module_direct_calls(k, module_ns, out);
        collect_same_module_direct_calls(v, module_ns, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_same_module_direct_calls(scrutinee, module_ns, out);
      for arm in arms {
        collect_same_module_direct_calls(&arm.body, module_ns, out);
      }
    }
    TypedExprKind::Lambda(func) => {
      for e in &func.body {
        collect_same_module_direct_calls(e, module_ns, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_same_module_direct_calls(target, module_ns, out);
      collect_same_module_direct_calls(value, module_ns, out);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|c| collect_same_module_direct_calls(c, module_ns, out));
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }
}

fn count_ast_nodes_in_exprs(exprs: &[TypedExpr]) -> usize {
  exprs.iter().map(count_ast_nodes).sum()
}

fn count_ast_nodes(expr: &TypedExpr) -> usize {
  let children: usize = match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => 0,
    TypedExprKind::Let { init, body, .. } => count_ast_nodes(init) + count_ast_nodes_in_exprs(body),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => count_ast_nodes(cond) + count_ast_nodes(then_branch) + count_ast_nodes(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => count_ast_nodes_in_exprs(xs),
    TypedExprKind::CallDynamic { callee, args } => count_ast_nodes(callee) + count_ast_nodes_in_exprs(args),
    TypedExprKind::CallMethod { receiver, args, .. } => count_ast_nodes(receiver) + count_ast_nodes_in_exprs(args),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => count_ast_nodes(trait_ref) + count_ast_nodes(receiver) + count_ast_nodes_in_exprs(args),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().map(|(_, v)| count_ast_nodes(v)).sum(),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => count_ast_nodes(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      count_ast_nodes(target) + updates.iter().map(|u| count_ast_nodes(&u.value)).sum::<usize>()
    }
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().map(|(k, v)| count_ast_nodes(k) + count_ast_nodes(v)).sum(),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      count_ast_nodes(scrutinee) + arms.iter().map(|a| count_ast_nodes(&a.body)).sum::<usize>()
    }
    TypedExprKind::Lambda(func) => count_ast_nodes_in_exprs(&func.body),
    TypedExprKind::ResetRef { target, value } => count_ast_nodes(target) + count_ast_nodes(value),
    TypedExprKind::JsHostBoundary(op) => {
      let mut total = 0;
      op.for_each_child(|c| total += count_ast_nodes(c));
      total
    }
  };
  1 + children
}

fn exprs_contain_inline_blocker(exprs: &[TypedExpr]) -> bool {
  exprs.iter().any(expr_contains_inline_blocker)
}

fn expr_contains_inline_blocker(expr: &TypedExpr) -> bool {
  if ty_blocks_inline(expr.ty.as_ref()) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::Recur(_)
    | TypedExprKind::Lambda(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::ResetRef { .. }
    | TypedExprKind::JsHostBoundary(_) => true,
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) => false,
    TypedExprKind::Let { binding, init, body } => {
      ty_blocks_inline(binding.ty.as_ref()) || expr_contains_inline_blocker(init) || exprs_contain_inline_blocker(body)
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_contains_inline_blocker(cond) || expr_contains_inline_blocker(then_branch) || expr_contains_inline_blocker(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => exprs_contain_inline_blocker(xs),
    TypedExprKind::CallDynamic { callee, args } => expr_contains_inline_blocker(callee) || exprs_contain_inline_blocker(args),
    TypedExprKind::CallMethod { receiver, args, .. } => expr_contains_inline_blocker(receiver) || exprs_contain_inline_blocker(args),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => expr_contains_inline_blocker(trait_ref) || expr_contains_inline_blocker(receiver) || exprs_contain_inline_blocker(args),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_contains_inline_blocker(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_contains_inline_blocker(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_contains_inline_blocker(target) || updates.iter().any(|u| expr_contains_inline_blocker(&u.value))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_contains_inline_blocker(k) || expr_contains_inline_blocker(v)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_contains_inline_blocker(scrutinee)
        || arms.iter().any(|arm| {
          let bad_binding = match &arm.pattern {
            TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| ty_blocks_inline(b.ty.as_ref())),
            TypedMatchPattern::Wildcard => false,
          };
          bad_binding || expr_contains_inline_blocker(&arm.body)
        })
    }
  }
}

fn count_internal_bindings_in_exprs(exprs: &[TypedExpr]) -> usize {
  exprs.iter().map(count_internal_bindings).sum()
}

fn count_internal_bindings(expr: &TypedExpr) -> usize {
  match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => 0,
    TypedExprKind::Let { init, body, .. } => 1 + count_internal_bindings(init) + count_internal_bindings_in_exprs(body),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => count_internal_bindings(cond) + count_internal_bindings(then_branch) + count_internal_bindings(else_branch),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => count_internal_bindings_in_exprs(xs),
    TypedExprKind::CallDynamic { callee, args } => count_internal_bindings(callee) + count_internal_bindings_in_exprs(args),
    TypedExprKind::CallMethod { receiver, args, .. } => count_internal_bindings(receiver) + count_internal_bindings_in_exprs(args),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => count_internal_bindings(trait_ref) + count_internal_bindings(receiver) + count_internal_bindings_in_exprs(args),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().map(|(_, v)| count_internal_bindings(v)).sum(),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => count_internal_bindings(target),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      count_internal_bindings(target) + updates.iter().map(|u| count_internal_bindings(&u.value)).sum::<usize>()
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .map(|(k, v)| count_internal_bindings(k) + count_internal_bindings(v))
      .sum(),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      count_internal_bindings(scrutinee)
        + arms
          .iter()
          .map(|arm| {
            let pat_count = match &arm.pattern {
              TypedMatchPattern::Variant { bindings, .. } => bindings.len(),
              TypedMatchPattern::Wildcard => 0,
            };
            pat_count + count_internal_bindings(&arm.body)
          })
          .sum::<usize>()
    }
    TypedExprKind::Lambda(func) => {
      func.params.len() + usize::from(func.rest_param.is_some()) + count_internal_bindings_in_exprs(&func.body)
    }
    TypedExprKind::ResetRef { target, value } => count_internal_bindings(target) + count_internal_bindings(value),
    TypedExprKind::JsHostBoundary(op) => {
      let mut total = 0;
      op.for_each_child(|c| total += count_internal_bindings(c));
      total
    }
  }
}

#[allow(clippy::too_many_arguments)]
fn inline_in_def(
  ns: &Arc<str>,
  def_name: &Arc<str>,
  def: &mut TypedDef,
  candidates: &HashMap<(Arc<str>, Arc<str>), InlineCandidate>,
  ctx: &OptPurityContext,
  next_idx: &mut Option<u16>,
  remaining_budget: &mut usize,
  stats: &mut TypedIrOptStats,
) {
  match &mut def.kind {
    TypedDefKind::Function(func) => {
      inline_in_fn(ns, def_name, func, candidates, ctx, next_idx, remaining_budget, stats);
    }
    TypedDefKind::GlobalRef { init, .. } => {
      inline_in_expr(ns, def_name, init, candidates, ctx, next_idx, remaining_budget, stats);
    }
    TypedDefKind::Const(init) => {
      inline_in_expr(ns, def_name, init, candidates, ctx, next_idx, remaining_budget, stats);
    }
    TypedDefKind::ImplDef(impl_def) => {
      for (_, m) in &mut impl_def.methods {
        inline_in_expr(ns, def_name, m, candidates, ctx, next_idx, remaining_budget, stats);
      }
    }
    TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
  }
}

#[allow(clippy::too_many_arguments)]
fn inline_in_fn(
  ns: &Arc<str>,
  def_name: &Arc<str>,
  func: &mut TypedFn,
  candidates: &HashMap<(Arc<str>, Arc<str>), InlineCandidate>,
  ctx: &OptPurityContext,
  next_idx: &mut Option<u16>,
  remaining_budget: &mut usize,
  stats: &mut TypedIrOptStats,
) {
  for e in &mut func.body {
    inline_in_expr(ns, def_name, e, candidates, ctx, next_idx, remaining_budget, stats);
  }
}

#[allow(clippy::too_many_arguments)]
fn inline_in_expr(
  ns: &Arc<str>,
  def_name: &Arc<str>,
  expr: &mut TypedExpr,
  candidates: &HashMap<(Arc<str>, Arc<str>), InlineCandidate>,
  ctx: &OptPurityContext,
  next_idx: &mut Option<u16>,
  remaining_budget: &mut usize,
  stats: &mut TypedIrOptStats,
) {
  // Bottom-up: inline inside child expressions first.
  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => return,
    TypedExprKind::Let { init, body, .. } => {
      inline_in_expr(ns, def_name, init, candidates, ctx, next_idx, remaining_budget, stats);
      for e in body {
        inline_in_expr(ns, def_name, e, candidates, ctx, next_idx, remaining_budget, stats);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      inline_in_expr(ns, def_name, cond, candidates, ctx, next_idx, remaining_budget, stats);
      inline_in_expr(ns, def_name, then_branch, candidates, ctx, next_idx, remaining_budget, stats);
      inline_in_expr(ns, def_name, else_branch, candidates, ctx, next_idx, remaining_budget, stats);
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
        inline_in_expr(ns, def_name, x, candidates, ctx, next_idx, remaining_budget, stats);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      inline_in_expr(ns, def_name, callee, candidates, ctx, next_idx, remaining_budget, stats);
      for a in args {
        inline_in_expr(ns, def_name, a, candidates, ctx, next_idx, remaining_budget, stats);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      inline_in_expr(ns, def_name, receiver, candidates, ctx, next_idx, remaining_budget, stats);
      for a in args {
        inline_in_expr(ns, def_name, a, candidates, ctx, next_idx, remaining_budget, stats);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      inline_in_expr(ns, def_name, trait_ref, candidates, ctx, next_idx, remaining_budget, stats);
      inline_in_expr(ns, def_name, receiver, candidates, ctx, next_idx, remaining_budget, stats);
      for a in args {
        inline_in_expr(ns, def_name, a, candidates, ctx, next_idx, remaining_budget, stats);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        inline_in_expr(ns, def_name, v, candidates, ctx, next_idx, remaining_budget, stats);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      inline_in_expr(ns, def_name, target, candidates, ctx, next_idx, remaining_budget, stats);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      inline_in_expr(ns, def_name, target, candidates, ctx, next_idx, remaining_budget, stats);
      for u in updates {
        inline_in_expr(ns, def_name, &mut u.value, candidates, ctx, next_idx, remaining_budget, stats);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        inline_in_expr(ns, def_name, k, candidates, ctx, next_idx, remaining_budget, stats);
        inline_in_expr(ns, def_name, v, candidates, ctx, next_idx, remaining_budget, stats);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      inline_in_expr(ns, def_name, scrutinee, candidates, ctx, next_idx, remaining_budget, stats);
      for arm in arms {
        inline_in_expr(ns, def_name, &mut arm.body, candidates, ctx, next_idx, remaining_budget, stats);
      }
    }
    TypedExprKind::Lambda(func) => {
      inline_in_fn(ns, def_name, func, candidates, ctx, next_idx, remaining_budget, stats);
    }
    TypedExprKind::ResetRef { target, value } => {
      inline_in_expr(ns, def_name, target, candidates, ctx, next_idx, remaining_budget, stats);
      inline_in_expr(ns, def_name, value, candidates, ctx, next_idx, remaining_budget, stats);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(&mut |c: &mut TypedExpr| {
        inline_in_expr(ns, def_name, c, candidates, ctx, next_idx, remaining_budget, stats);
      });
    }
  }

  if *remaining_budget == 0 {
    return;
  }

  let TypedExprKind::CallDirect {
    callee_ns,
    callee_def,
    args,
  } = &expr.kind
  else {
    return;
  };

  // Same-module, non-self call only.
  if callee_ns != ns || callee_def == def_name {
    return;
  }
  let Some(cand) = candidates.get(&(callee_ns.clone(), callee_def.clone())) else {
    return;
  };
  if args.len() != cand.params.len() || expr.ty != cand.return_ty {
    return;
  }
  if !args.iter().zip(&cand.params).all(|(arg, param)| arg.ty == param.ty) {
    return;
  }

  // Gate: all arguments are provably pure/total OR every parameter is used <= 1 time.
  let all_args_pure = args
    .iter()
    .all(|a| is_pure_expr_with_impure_consts(a, &ctx.pure_fns, &ctx.impure_consts));
  let all_params_single_use = cand.param_use_counts.iter().all(|&c| c <= 1);
  if !all_args_pure && !all_params_single_use {
    return;
  }

  let all_args_atomic = args.iter().all(is_atomic_inline_arg);
  let needed_param_bindings = if all_args_atomic { 0 } else { cand.params.len() };
  let Some(total_needed) = needed_param_bindings
    .checked_add(cand.internal_binding_count)
    .and_then(|n| u16::try_from(n).ok())
  else {
    return;
  };
  if !can_allocate_indices(*next_idx, total_needed) {
    return;
  }

  let call_ty = expr.ty.clone();
  let call_loc = expr.location.clone();
  let TypedExprKind::CallDirect { args: owned_args, .. } =
    std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
  else {
    unreachable!();
  };

  let mut body = cand.body.clone();
  let mut subs: HashMap<LocalKey, InlineSubst> = HashMap::new();

  if all_args_atomic {
    for (param, arg) in cand.params.iter().zip(owned_args) {
      subs.insert((param.idx, param.sym.clone()), InlineSubst::Expr(arg));
    }
    for e in &mut body {
      alpha_rename_and_substitute(e, &mut subs, next_idx);
    }
    *expr = stmts_to_expr(body, call_ty, call_loc);
  } else {
    let mut fresh_params: Vec<(TypedParam, TypedExpr)> = Vec::with_capacity(cand.params.len());
    for (param, arg) in cand.params.iter().zip(owned_args) {
      let fresh = alloc_inline_param(param, next_idx);
      subs.insert((param.idx, param.sym.clone()), InlineSubst::Local(fresh.clone()));
      fresh_params.push((fresh, arg));
    }
    for e in &mut body {
      alpha_rename_and_substitute(e, &mut subs, next_idx);
    }
    // Wrap in nested `Let` bindings in strict left-to-right evaluation order.
    let mut wrapped = body;
    for (binding, init) in fresh_params.into_iter().rev() {
      let let_expr = TypedExpr {
        ty: call_ty.clone(),
        kind: TypedExprKind::Let {
          binding,
          init: Box::new(init),
          body: wrapped,
        },
        location: call_loc.clone(),
      };
      wrapped = vec![let_expr];
    }
    *expr = wrapped.into_iter().next().expect("non-empty wrapped let");
  }

  *remaining_budget -= 1;
  stats.inlined_calls += 1;
}

fn is_atomic_inline_arg(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::Local { .. } => true,
    TypedExprKind::Literal(lit) => is_propagatable_literal(lit, true),
    _ => false,
  }
}

fn alloc_inline_param(orig: &TypedParam, next_idx: &mut Option<u16>) -> TypedParam {
  let idx = next_idx.expect("pre-checked fresh local index availability");
  *next_idx = idx.checked_add(1);
  TypedParam {
    sym: Arc::from(format!("{}__in_{idx}", orig.sym)),
    idx,
    ty: orig.ty.clone(),
  }
}

fn alpha_rename_and_substitute(expr: &mut TypedExpr, subs: &mut HashMap<LocalKey, InlineSubst>, next_idx: &mut Option<u16>) {
  match &mut expr.kind {
    TypedExprKind::Local { sym, idx } => {
      if let Some(replacement) = subs.get(&(*idx, sym.clone())) {
        match replacement {
          InlineSubst::Local(target) => {
            *sym = target.sym.clone();
            *idx = target.idx;
          }
          InlineSubst::Expr(arg_expr) => {
            let loc = expr.location.clone();
            *expr = arg_expr.clone();
            if expr.location.is_none() {
              expr.location = loc;
            }
          }
        }
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      alpha_rename_and_substitute(init, subs, next_idx);
      let old_key = (binding.idx, binding.sym.clone());
      let fresh = alloc_inline_param(binding, next_idx);
      *binding = fresh.clone();
      let prev = subs.insert(old_key.clone(), InlineSubst::Local(fresh));
      for e in body {
        alpha_rename_and_substitute(e, subs, next_idx);
      }
      if let Some(prev_val) = prev {
        subs.insert(old_key, prev_val);
      } else {
        subs.remove(&old_key);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      alpha_rename_and_substitute(scrutinee, subs, next_idx);
      for arm in arms {
        let mut saved: Vec<(LocalKey, Option<InlineSubst>)> = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &mut arm.pattern {
          for b in bindings.iter_mut() {
            let old_key = (b.idx, b.sym.clone());
            let fresh = alloc_inline_param(b, next_idx);
            *b = fresh.clone();
            let prev = subs.insert(old_key.clone(), InlineSubst::Local(fresh));
            saved.push((old_key, prev));
          }
        }
        alpha_rename_and_substitute(&mut arm.body, subs, next_idx);
        for (old_key, prev) in saved.into_iter().rev() {
          if let Some(prev_val) = prev {
            subs.insert(old_key, prev_val);
          } else {
            subs.remove(&old_key);
          }
        }
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      alpha_rename_and_substitute(cond, subs, next_idx);
      alpha_rename_and_substitute(then_branch, subs, next_idx);
      alpha_rename_and_substitute(else_branch, subs, next_idx);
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
        alpha_rename_and_substitute(x, subs, next_idx);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      alpha_rename_and_substitute(callee, subs, next_idx);
      for a in args {
        alpha_rename_and_substitute(a, subs, next_idx);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      alpha_rename_and_substitute(receiver, subs, next_idx);
      for a in args {
        alpha_rename_and_substitute(a, subs, next_idx);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      alpha_rename_and_substitute(trait_ref, subs, next_idx);
      alpha_rename_and_substitute(receiver, subs, next_idx);
      for a in args {
        alpha_rename_and_substitute(a, subs, next_idx);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        alpha_rename_and_substitute(v, subs, next_idx);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      alpha_rename_and_substitute(target, subs, next_idx);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      alpha_rename_and_substitute(target, subs, next_idx);
      for u in updates {
        alpha_rename_and_substitute(&mut u.value, subs, next_idx);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        alpha_rename_and_substitute(k, subs, next_idx);
        alpha_rename_and_substitute(v, subs, next_idx);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      alpha_rename_and_substitute(target, subs, next_idx);
      alpha_rename_and_substitute(value, subs, next_idx);
    }
    TypedExprKind::Lambda(_)
    | TypedExprKind::JsHostBoundary(_)
    | TypedExprKind::Literal(_)
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }
}
