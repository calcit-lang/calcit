//! `:features`-driven optimization pass for [`TypedProgram`].
//!
//! Operates directly on lowered [`TypedProgram`] IR while preserving every
//! [`crate::typed_ir_lint`] type, scope, exhaustiveness, and `Never` invariant:
//!
//! 1. **Pure constant folding & propagation**: folds pure scalar arithmetic,
//!    remainder (safe integers with non-zero divisor), comparison, boolean, and
//!    string operations when all operands are compile-time literals (never
//!    folding division/remainder by zero, NaN, non-finite results, or values
//!    violating a refined numeric type), and propagates immutable `let`-bound
//!    literals into non-mutated body uses.
//! 2. **Dead-branch elimination**: simplifies `If` expressions whose condition
//!    is a statically-known boolean literal to the live branch without altering
//!    `Never` or branch typing.
//! 3. **Redundant `let` elimination**: drops unused `let` bindings strictly
//!    when the initializer is provably pure and total, eliminates trivial
//!    identity `let`s (`let ((x e)) x`), and copy-propagates trivial
//!    `Local`-bound `let`s while respecting shadowing and `ResetRef`.
//! 4. **Conservative small pure helper inlining**: inlines small (`<= 16` AST
//!    nodes), non-recursive, zero-effect, non-variadic, non-async, same-module
//!    `CallDirect` helpers at call sites while preserving strict LTR evaluation
//!    order, zero duplicate evaluation, and all top-level definitions.
//! 5. **Collection pipeline stream fusion**: fuses adjacent `List<T>` `map`,
//!    `filter`, and `foldl` stages with inline `Lambda` callbacks bottom-up to
//!    a fixpoint so JS, Native, and WASM backends share single-pass loops.

pub mod inline;
mod stream_fusion;

pub use inline::{InlineConfig, InlineHooks, inline_helpers_with_config, inline_helpers_with_hooks};

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::Serialize;

use crate::calcit::{CORE_NS, CalcitProc, CalcitTypeAnnotation};
use crate::typed_ir::{
  TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedJsHostOp, TypedLiteral, TypedMatchPattern,
  TypedProgram,
};

/// Summary counters produced by [`optimize_typed_program`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub struct TypedIrOptStats {
  pub folded_constants: usize,
  pub propagated_constants: usize,
  pub eliminated_branches: usize,
  pub eliminated_pure_lets: usize,
  pub inlined_calls: usize,
  pub fused_pipelines: usize,
}

impl TypedIrOptStats {
  pub fn merge(&mut self, other: Self) {
    self.folded_constants += other.folded_constants;
    self.propagated_constants += other.propagated_constants;
    self.eliminated_branches += other.eliminated_branches;
    self.eliminated_pure_lets += other.eliminated_pure_lets;
    self.inlined_calls += other.inlined_calls;
    self.fused_pipelines += other.fused_pipelines;
  }
}

pub(super) struct OptPurityContext {
  pub(super) pure_fns: HashSet<(Arc<str>, Arc<str>)>,
  pub(super) impure_consts: HashSet<(Arc<str>, Arc<str>)>,
}

pub(super) fn build_opt_purity_context(program: &TypedProgram) -> OptPurityContext {
  let pure_fns = compute_provably_pure_defs(program);
  let mut impure_consts: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if matches!(def.kind, TypedDefKind::Const(_)) && !pure_fns.contains(&(ns.clone(), def_name.clone())) {
        impure_consts.insert((ns.clone(), def_name.clone()));
      }
    }
  }
  OptPurityContext { pure_fns, impure_consts }
}

/// Fuse adjacent `List<T>` collection pipelines (`map`, `filter`, `foldl`/`fold`)
/// across every definition in `program`.
pub fn fuse_collection_pipelines_in_program(program: &mut TypedProgram) -> TypedIrOptStats {
  let ctx = build_opt_purity_context(program);
  let mut stats = TypedIrOptStats::default();
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      stream_fusion::fuse_collection_pipelines_in_def(def, &ctx, &mut stats);
    }
  }
  stats
}

/// Run effect-aware constant folding & propagation, dead-branch elimination,
/// redundant `let` elimination, conservative small pure helper inlining, and
/// collection pipeline stream fusion across every definition in `program`.
pub fn optimize_typed_program(program: &mut TypedProgram) -> TypedIrOptStats {
  let ctx = build_opt_purity_context(program);
  let mut stats = TypedIrOptStats::default();

  // Pass 1: local constant folding, propagation, dead-branch elimination, and redundant `let` DCE.
  optimize_all_defs(program, &ctx, &mut stats);

  // Pass 2: conservative small pure helper inlining (at call sites only; never deletes defs).
  let inlined_before = stats.inlined_calls;
  inline::inline_small_pure_helpers(program, &ctx, &mut stats);

  // Pass 3: re-run local simplification when inlining exposed new constant/branch/let opportunities.
  if stats.inlined_calls > inlined_before {
    optimize_all_defs(program, &ctx, &mut stats);
  }

  // Pass 4: collection pipeline stream fusion (and clean up any trivial lets/branches exposed by fusion).
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      let fused_before = stats.fused_pipelines;
      stream_fusion::fuse_collection_pipelines_in_def(def, &ctx, &mut stats);
      if stats.fused_pipelines > fused_before {
        optimize_def(def, &ctx, &mut stats);
      }
    }
  }

  stats
}

fn optimize_all_defs(program: &mut TypedProgram, ctx: &OptPurityContext, stats: &mut TypedIrOptStats) {
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      optimize_def(def, ctx, stats);
    }
  }
}

fn optimize_def(def: &mut crate::typed_ir::TypedDef, ctx: &OptPurityContext, stats: &mut TypedIrOptStats) {
  match &mut def.kind {
    TypedDefKind::Function(func) => optimize_fn(func, ctx, stats),
    TypedDefKind::GlobalRef { init, .. } => optimize_expr(init, ctx, stats),
    TypedDefKind::ImplDef(impl_def) => {
      for (_, method_expr) in &mut impl_def.methods {
        optimize_expr(method_expr, ctx, stats);
      }
    }
    TypedDefKind::Const(expr) => optimize_expr(expr, ctx, stats),
    TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
  }
}

fn optimize_fn(func: &mut TypedFn, ctx: &OptPurityContext, stats: &mut TypedIrOptStats) {
  for expr in &mut func.body {
    optimize_expr(expr, ctx, stats);
  }
}

fn optimize_expr(expr: &mut TypedExpr, ctx: &OptPurityContext, stats: &mut TypedIrOptStats) {
  // Handle `If` first so dead branches are eliminated before we touch them.
  if matches!(expr.kind, TypedExprKind::If { .. }) {
    let TypedExprKind::If {
      mut cond,
      mut then_branch,
      mut else_branch,
    } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
    else {
      unreachable!();
    };

    optimize_expr(&mut cond, ctx, stats);
    if let TypedExprKind::Literal(TypedLiteral::Bool(flag)) = &cond.kind {
      stats.eliminated_branches += 1;
      let mut live = if *flag { *then_branch } else { *else_branch };
      optimize_expr(&mut live, ctx, stats);
      *expr = live;
      return;
    }

    optimize_expr(&mut then_branch, ctx, stats);
    optimize_expr(&mut else_branch, ctx, stats);
    expr.kind = TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    };
    return;
  }

  // Handle `Let`: optimize `init`, propagate trivial `Literal`/`Local` bindings
  // into `body` (respecting exact types, shadowing, and `ResetRef`), optimize
  // `body`, and eliminate identity or unused pure `Let` bindings.
  if matches!(expr.kind, TypedExprKind::Let { .. }) {
    let TypedExprKind::Let {
      binding,
      mut init,
      mut body,
    } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
    else {
      unreachable!();
    };

    optimize_expr(&mut init, ctx, stats);

    // Constant propagation for immutable `Let`-bound literals.
    if let TypedExprKind::Literal(lit) = &init.kind
      && binding.ty == init.ty
      && literal_fits_expr_ty(lit, init.ty.as_ref())
      && !exprs_reset_local(&body, &binding.sym, binding.idx)
    {
      let use_count = stream_fusion::count_local_uses_in_exprs(&body, &(binding.idx, binding.sym.clone()));
      if use_count > 0 && is_propagatable_literal(lit, use_count > 1) {
        let replaced = propagate_literal_in_exprs(&mut body, &binding.sym, binding.idx, lit, &init.ty);
        stats.propagated_constants += replaced;
      }
    } else if let TypedExprKind::Local {
      sym: src_sym,
      idx: src_idx,
    } = &init.kind
      && binding.ty == init.ty
      && !matches!(init.ty.as_ref(), CalcitTypeAnnotation::Ref(..))
      && !exprs_reset_local(&body, &binding.sym, binding.idx)
      && !exprs_reset_local(&body, src_sym, *src_idx)
    {
      // Copy propagation for trivial `Local`-bound `Let`s (shadowing-safe).
      propagate_local_copy_in_exprs(&mut body, &binding.sym, binding.idx, src_sym, *src_idx, &init.ty);
    }

    for item in &mut body {
      optimize_expr(item, ctx, stats);
    }

    // Identity `let`: `let ((x e)) x` -> `e` when types match identically.
    if body.len() == 1
      && binding.ty == init.ty
      && expr.ty == init.ty
      && body[0].ty == init.ty
      && matches!(
        &body[0].kind,
        TypedExprKind::Local { sym, idx } if *sym == binding.sym && *idx == binding.idx
      )
    {
      stats.eliminated_pure_lets += 1;
      *expr = *init;
      return;
    }

    if !exprs_use_local(&body, &binding.sym, binding.idx) && is_pure_expr_with_impure_consts(&init, &ctx.pure_fns, &ctx.impure_consts) {
      stats.eliminated_pure_lets += 1;
      match body.len() {
        0 => {
          expr.kind = TypedExprKind::Literal(TypedLiteral::Unit);
        }
        1 => {
          *expr = body.into_iter().next().expect("single body expr");
        }
        _ => {
          expr.kind = TypedExprKind::Do(body);
        }
      }
      return;
    }

    expr.kind = TypedExprKind::Let { binding, init, body };
    return;
  }

  // Recursively optimize child expressions for every other variant.
  match &mut expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
    TypedExprKind::Let { .. } | TypedExprKind::If { .. } => unreachable!(),
    TypedExprKind::Recur(args)
    | TypedExprKind::Do(args)
    | TypedExprKind::TupleLiteral { elements: args }
    | TypedExprKind::ListLiteral { elements: args, .. }
    | TypedExprKind::SetLiteral { elements: args, .. } => {
      for item in args {
        optimize_expr(item, ctx, stats);
      }
    }
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => {
      for arg in args {
        optimize_expr(arg, ctx, stats);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      optimize_expr(callee, ctx, stats);
      for arg in args {
        optimize_expr(arg, ctx, stats);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      optimize_expr(receiver, ctx, stats);
      for arg in args {
        optimize_expr(arg, ctx, stats);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      optimize_expr(trait_ref, ctx, stats);
      optimize_expr(receiver, ctx, stats);
      for arg in args {
        optimize_expr(arg, ctx, stats);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, value) in fields {
        optimize_expr(value, ctx, stats);
      }
    }
    TypedExprKind::StructFieldGet { target, .. } => optimize_expr(target, ctx, stats),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      optimize_expr(target, ctx, stats);
      for update in updates {
        optimize_expr(&mut update.value, ctx, stats);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for payload in payloads {
        optimize_expr(payload, ctx, stats);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      optimize_expr(scrutinee, ctx, stats);
      for arm in arms {
        optimize_expr(&mut arm.body, ctx, stats);
      }
    }
    TypedExprKind::TupleNth { tuple, .. } => optimize_expr(tuple, ctx, stats),
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        optimize_expr(k, ctx, stats);
        optimize_expr(v, ctx, stats);
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => optimize_expr(value, ctx, stats),
    TypedExprKind::AnyDowncast { boxed, .. } => optimize_expr(boxed, ctx, stats),
    TypedExprKind::Lambda(func) => optimize_fn(func, ctx, stats),
    TypedExprKind::ResetRef { target, value } => {
      optimize_expr(target, ctx, stats);
      optimize_expr(value, ctx, stats);
    }
    TypedExprKind::JsHostBoundary(op) => optimize_js_host_op(op, ctx, stats),
  }

  // Attempt constant folding after operands are optimized.
  if let Some(folded) = try_fold_constant(expr) {
    stats.folded_constants += 1;
    expr.kind = TypedExprKind::Literal(folded);
  }
}

fn optimize_js_host_op(op: &mut TypedJsHostOp, ctx: &OptPurityContext, stats: &mut TypedIrOptStats) {
  op.for_each_child_mut(&mut |child: &mut TypedExpr| optimize_expr(child, ctx, stats));
}

// ---------------------------------------------------------------------------
// Constant folding
// ---------------------------------------------------------------------------

fn literal_fits_expr_ty(lit: &TypedLiteral, expr_ty: &CalcitTypeAnnotation) -> bool {
  match lit {
    TypedLiteral::Number(n) => {
      if !n.is_finite() {
        return false;
      }
      match expr_ty {
        CalcitTypeAnnotation::Number => true,
        CalcitTypeAnnotation::Numeric(refinement) => refinement.accepts(*n),
        _ => false,
      }
    }
    TypedLiteral::Bool(_) => matches!(expr_ty, CalcitTypeAnnotation::Bool),
    TypedLiteral::Str(_) => matches!(expr_ty, CalcitTypeAnnotation::String),
    TypedLiteral::Tag(_) => matches!(expr_ty, CalcitTypeAnnotation::Tag),
    TypedLiteral::Unit => matches!(expr_ty, CalcitTypeAnnotation::Unit),
    TypedLiteral::Nil => matches!(expr_ty, CalcitTypeAnnotation::Nil),
    TypedLiteral::Buffer(_) => matches!(expr_ty, CalcitTypeAnnotation::Buffer),
  }
}

fn try_fold_constant(expr: &TypedExpr) -> Option<TypedLiteral> {
  let folded = match &expr.kind {
    TypedExprKind::CallProc { proc, args } => fold_proc(*proc, args)?,
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS => fold_core_call(callee_def.as_ref(), args)?,
    _ => return None,
  };

  if literal_fits_expr_ty(&folded, expr.ty.as_ref()) {
    Some(folded)
  } else {
    None
  }
}

fn as_finite_number(expr: &TypedExpr) -> Option<f64> {
  match &expr.kind {
    TypedExprKind::Literal(TypedLiteral::Number(n)) if n.is_finite() => Some(*n),
    _ => None,
  }
}

/// Largest integer represented exactly as an IEEE-754 f64 across all backends (`2^53 - 1`).
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

fn as_safe_int(expr: &TypedExpr) -> Option<i64> {
  let n = as_finite_number(expr)?;
  (n.fract() == 0.0 && n.abs() <= MAX_SAFE_INTEGER).then_some(n as i64)
}

/// Whether a literal is safe and cheap to propagate/substitute into use sites.
pub(super) fn is_propagatable_literal(lit: &TypedLiteral, multi_use: bool) -> bool {
  match lit {
    TypedLiteral::Unit | TypedLiteral::Nil | TypedLiteral::Bool(_) | TypedLiteral::Tag(_) => true,
    TypedLiteral::Number(n) => n.is_finite(),
    TypedLiteral::Str(s) => !multi_use || s.len() <= 64,
    TypedLiteral::Buffer(_) => false,
  }
}

fn as_bool(expr: &TypedExpr) -> Option<bool> {
  match &expr.kind {
    TypedExprKind::Literal(TypedLiteral::Bool(b)) => Some(*b),
    _ => None,
  }
}

fn as_str(expr: &TypedExpr) -> Option<&str> {
  match &expr.kind {
    TypedExprKind::Literal(TypedLiteral::Str(s)) => Some(s.as_ref()),
    _ => None,
  }
}

fn scalar_literal_eq(lhs: &TypedExpr, rhs: &TypedExpr) -> Option<bool> {
  let (TypedExprKind::Literal(a), TypedExprKind::Literal(b)) = (&lhs.kind, &rhs.kind) else {
    return None;
  };
  match (a, b) {
    (TypedLiteral::Number(x), TypedLiteral::Number(y)) if x.is_finite() && y.is_finite() => Some(x == y),
    (TypedLiteral::Number(_), _) | (_, TypedLiteral::Number(_)) => {
      // Do not fold comparisons involving non-finite numbers or buffers.
      if matches!(a, TypedLiteral::Number(x) if !x.is_finite())
        || matches!(b, TypedLiteral::Number(y) if !y.is_finite())
        || matches!(a, TypedLiteral::Buffer(_))
        || matches!(b, TypedLiteral::Buffer(_))
      {
        None
      } else {
        Some(false)
      }
    }
    (TypedLiteral::Buffer(_), _) | (_, TypedLiteral::Buffer(_)) => None,
    (TypedLiteral::Bool(x), TypedLiteral::Bool(y)) => Some(x == y),
    (TypedLiteral::Str(x), TypedLiteral::Str(y)) => Some(x == y),
    (TypedLiteral::Tag(x), TypedLiteral::Tag(y)) => Some(x == y),
    (TypedLiteral::Nil, TypedLiteral::Nil) => Some(true),
    (TypedLiteral::Unit, TypedLiteral::Unit) => Some(true),
    _ => Some(false),
  }
}

fn fold_proc(proc: CalcitProc, args: &[TypedExpr]) -> Option<TypedLiteral> {
  match (proc, args) {
    (CalcitProc::NativeAdd, [a, b]) => {
      let res = as_finite_number(a)? + as_finite_number(b)?;
      res.is_finite().then_some(TypedLiteral::Number(res))
    }
    (CalcitProc::NativeMinus, [a, b]) => {
      let res = as_finite_number(a)? - as_finite_number(b)?;
      res.is_finite().then_some(TypedLiteral::Number(res))
    }
    (CalcitProc::NativeMultiply, [a, b]) => {
      let res = as_finite_number(a)? * as_finite_number(b)?;
      res.is_finite().then_some(TypedLiteral::Number(res))
    }
    (CalcitProc::NativeDivide, [a, b]) => {
      let lhs = as_finite_number(a)?;
      let rhs = as_finite_number(b)?;
      if rhs == 0.0 {
        return None;
      }
      let res = lhs / rhs;
      res.is_finite().then_some(TypedLiteral::Number(res))
    }
    (CalcitProc::NativeNumberRem, [a, b]) => {
      let lhs = as_safe_int(a)?;
      let rhs = as_safe_int(b)?;
      if rhs == 0 {
        return None;
      }
      Some(TypedLiteral::Number((lhs % rhs) as f64))
    }
    (CalcitProc::NativeLessThan, [a, b]) => Some(TypedLiteral::Bool(as_finite_number(a)? < as_finite_number(b)?)),
    (CalcitProc::NativeGreaterThan, [a, b]) => Some(TypedLiteral::Bool(as_finite_number(a)? > as_finite_number(b)?)),
    (CalcitProc::NativeEquals, [a, b]) => Some(TypedLiteral::Bool(scalar_literal_eq(a, b)?)),
    (CalcitProc::Not, [a]) => Some(TypedLiteral::Bool(!as_bool(a)?)),
    (CalcitProc::Floor, [a]) => {
      let res = as_finite_number(a)?.floor();
      res.is_finite().then_some(TypedLiteral::Number(res))
    }
    (CalcitProc::Ceil, [a]) => {
      let res = as_finite_number(a)?.ceil();
      res.is_finite().then_some(TypedLiteral::Number(res))
    }
    (CalcitProc::IsInteger, [a]) => Some(TypedLiteral::Bool(as_finite_number(a)?.fract() == 0.0)),
    (CalcitProc::NativeStrConcat, [a, b]) => Some(TypedLiteral::Str(Arc::from(format!("{}{}", as_str(a)?, as_str(b)?)))),
    (CalcitProc::NativeStrCount, [a]) => Some(TypedLiteral::Number(as_str(a)?.chars().count() as f64)),
    (CalcitProc::NativeStrEmpty, [a]) => Some(TypedLiteral::Bool(as_str(a)?.is_empty())),
    (CalcitProc::IsBlank, [a]) => Some(TypedLiteral::Bool(as_str(a)?.trim().is_empty())),
    (CalcitProc::StartsWith, [s, prefix]) => Some(TypedLiteral::Bool(as_str(s)?.starts_with(as_str(prefix)?))),
    (CalcitProc::EndsWith, [s, suffix]) => Some(TypedLiteral::Bool(as_str(s)?.ends_with(as_str(suffix)?))),
    (CalcitProc::NativeStrIncludes, [s, sub]) => Some(TypedLiteral::Bool(as_str(s)?.contains(as_str(sub)?))),
    (CalcitProc::NativeStrReplace, [s, from, to]) => Some(TypedLiteral::Str(Arc::from(as_str(s)?.replace(as_str(from)?, as_str(to)?)))),
    (CalcitProc::Trim, [s]) => Some(TypedLiteral::Str(Arc::from(as_str(s)?.trim()))),
    (CalcitProc::NilQuestion, [a]) => match &a.kind {
      TypedExprKind::Literal(TypedLiteral::Nil) => Some(TypedLiteral::Bool(true)),
      TypedExprKind::Literal(_) => Some(TypedLiteral::Bool(false)),
      _ => None,
    },
    _ => None,
  }
}

fn fold_core_call(def: &str, args: &[TypedExpr]) -> Option<TypedLiteral> {
  if let Ok(proc) = def.parse::<CalcitProc>() {
    return fold_proc(proc, args);
  }
  match def {
    "+" => {
      let mut acc = 0.0_f64;
      for arg in args {
        acc += as_finite_number(arg)?;
        if !acc.is_finite() {
          return None;
        }
      }
      Some(TypedLiteral::Number(acc))
    }
    "-" => match args {
      [x] => {
        let res = -as_finite_number(x)?;
        res.is_finite().then_some(TypedLiteral::Number(res))
      }
      [first, rest @ ..] if !rest.is_empty() => {
        let mut acc = as_finite_number(first)?;
        for arg in rest {
          acc -= as_finite_number(arg)?;
          if !acc.is_finite() {
            return None;
          }
        }
        Some(TypedLiteral::Number(acc))
      }
      _ => None,
    },
    "*" => {
      let mut acc = 1.0_f64;
      for arg in args {
        acc *= as_finite_number(arg)?;
        if !acc.is_finite() {
          return None;
        }
      }
      Some(TypedLiteral::Number(acc))
    }
    "/" => match args {
      [x] => {
        let denom = as_finite_number(x)?;
        if denom == 0.0 {
          return None;
        }
        let res = 1.0 / denom;
        res.is_finite().then_some(TypedLiteral::Number(res))
      }
      [first, rest @ ..] if !rest.is_empty() => {
        let mut acc = as_finite_number(first)?;
        for arg in rest {
          let denom = as_finite_number(arg)?;
          if denom == 0.0 {
            return None;
          }
          acc /= denom;
          if !acc.is_finite() {
            return None;
          }
        }
        Some(TypedLiteral::Number(acc))
      }
      _ => None,
    },
    "<" if args.len() >= 2 => fold_number_chain(args, |a, b| a < b),
    "<=" | "&<=" if args.len() >= 2 => fold_number_chain(args, |a, b| a <= b),
    ">" if args.len() >= 2 => fold_number_chain(args, |a, b| a > b),
    ">=" | "&>=" if args.len() >= 2 => fold_number_chain(args, |a, b| a >= b),
    "=" if args.len() >= 2 => {
      for pair in args.windows(2) {
        if !scalar_literal_eq(&pair[0], &pair[1])? {
          return Some(TypedLiteral::Bool(false));
        }
      }
      Some(TypedLiteral::Bool(true))
    }
    "not=" | "/=" => match args {
      [a, b] => Some(TypedLiteral::Bool(!scalar_literal_eq(a, b)?)),
      _ => None,
    },
    "str" => {
      let mut out = String::new();
      for arg in args {
        out.push_str(as_str(arg)?);
      }
      Some(TypedLiteral::Str(Arc::from(out)))
    }
    "non-nil?" => match args {
      [a] => match &a.kind {
        TypedExprKind::Literal(TypedLiteral::Nil) => Some(TypedLiteral::Bool(false)),
        TypedExprKind::Literal(_) => Some(TypedLiteral::Bool(true)),
        _ => None,
      },
      _ => None,
    },
    _ => None,
  }
}

fn fold_number_chain(args: &[TypedExpr], cmp: impl Fn(f64, f64) -> bool) -> Option<TypedLiteral> {
  let nums: Vec<f64> = args.iter().map(as_finite_number).collect::<Option<Vec<_>>>()?;
  let result = nums.windows(2).all(|w| cmp(w[0], w[1]));
  Some(TypedLiteral::Bool(result))
}

// ---------------------------------------------------------------------------
// Local variable use analysis (shadowing-aware)
// ---------------------------------------------------------------------------

fn exprs_use_local(exprs: &[TypedExpr], sym: &Arc<str>, idx: u16) -> bool {
  exprs.iter().any(|e| expr_uses_local(e, sym, idx))
}

fn expr_uses_local(expr: &TypedExpr, sym: &Arc<str>, idx: u16) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Local { sym: s, idx: i } => s == sym && *i == idx,
    TypedExprKind::Let { binding, init, body } => {
      if expr_uses_local(init, sym, idx) {
        return true;
      }
      if binding.sym == *sym && binding.idx == idx {
        return false;
      }
      exprs_use_local(body, sym, idx)
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_uses_local(cond, sym, idx) || expr_uses_local(then_branch, sym, idx) || expr_uses_local(else_branch, sym, idx),
    TypedExprKind::Recur(items)
    | TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::CallDirect { args: items, .. }
    | TypedExprKind::CallProc { args: items, .. }
    | TypedExprKind::EnumConstruct { payloads: items, .. } => exprs_use_local(items, sym, idx),
    TypedExprKind::CallDynamic { callee, args } => expr_uses_local(callee, sym, idx) || exprs_use_local(args, sym, idx),
    TypedExprKind::CallMethod { receiver, args, .. } => expr_uses_local(receiver, sym, idx) || exprs_use_local(args, sym, idx),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => expr_uses_local(trait_ref, sym, idx) || expr_uses_local(receiver, sym, idx) || exprs_use_local(args, sym, idx),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_uses_local(v, sym, idx)),
    TypedExprKind::StructFieldGet { target, .. } => expr_uses_local(target, sym, idx),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_uses_local(target, sym, idx) || updates.iter().any(|u| expr_uses_local(&u.value, sym, idx))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      if expr_uses_local(scrutinee, sym, idx) {
        return true;
      }
      arms.iter().any(|arm| {
        let shadowed = match &arm.pattern {
          TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.sym == *sym && b.idx == idx),
          TypedMatchPattern::Wildcard => false,
        };
        !shadowed && expr_uses_local(&arm.body, sym, idx)
      })
    }
    TypedExprKind::TupleNth { tuple, .. } => expr_uses_local(tuple, sym, idx),
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_uses_local(k, sym, idx) || expr_uses_local(v, sym, idx)),
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => expr_uses_local(value, sym, idx),
    TypedExprKind::AnyDowncast { boxed, .. } => expr_uses_local(boxed, sym, idx),
    TypedExprKind::Lambda(func) => {
      let shadowed = func.params.iter().any(|p| p.sym == *sym && p.idx == idx)
        || func.rest_param.as_ref().is_some_and(|p| p.sym == *sym && p.idx == idx);
      !shadowed && exprs_use_local(&func.body, sym, idx)
    }
    TypedExprKind::ResetRef { target, value } => expr_uses_local(target, sym, idx) || expr_uses_local(value, sym, idx),
    TypedExprKind::JsHostBoundary(op) => {
      let mut used = false;
      op.for_each_child(|child| {
        if !used && expr_uses_local(child, sym, idx) {
          used = true;
        }
      });
      used
    }
  }
}

fn exprs_reset_local(exprs: &[TypedExpr], sym: &Arc<str>, idx: u16) -> bool {
  exprs.iter().any(|e| expr_resets_local(e, sym, idx))
}

fn expr_resets_local(expr: &TypedExpr, sym: &Arc<str>, idx: u16) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => false,
    TypedExprKind::ResetRef { target, value } => {
      expr_uses_local(target, sym, idx) || expr_resets_local(target, sym, idx) || expr_resets_local(value, sym, idx)
    }
    TypedExprKind::Let { binding, init, body } => {
      if expr_resets_local(init, sym, idx) {
        return true;
      }
      if binding.sym == *sym && binding.idx == idx {
        return false;
      }
      exprs_reset_local(body, sym, idx)
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_resets_local(cond, sym, idx) || expr_resets_local(then_branch, sym, idx) || expr_resets_local(else_branch, sym, idx),
    TypedExprKind::Recur(items)
    | TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::CallDirect { args: items, .. }
    | TypedExprKind::CallProc { args: items, .. }
    | TypedExprKind::EnumConstruct { payloads: items, .. } => exprs_reset_local(items, sym, idx),
    TypedExprKind::CallDynamic { callee, args } => expr_resets_local(callee, sym, idx) || exprs_reset_local(args, sym, idx),
    TypedExprKind::CallMethod { receiver, args, .. } => expr_resets_local(receiver, sym, idx) || exprs_reset_local(args, sym, idx),
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => expr_resets_local(trait_ref, sym, idx) || expr_resets_local(receiver, sym, idx) || exprs_reset_local(args, sym, idx),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_resets_local(v, sym, idx)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_resets_local(target, sym, idx),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_resets_local(target, sym, idx) || updates.iter().any(|u| expr_resets_local(&u.value, sym, idx))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_resets_local(k, sym, idx) || expr_resets_local(v, sym, idx)),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      if expr_resets_local(scrutinee, sym, idx) {
        return true;
      }
      arms.iter().any(|arm| {
        let shadowed = match &arm.pattern {
          TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.sym == *sym && b.idx == idx),
          TypedMatchPattern::Wildcard => false,
        };
        !shadowed && expr_resets_local(&arm.body, sym, idx)
      })
    }
    TypedExprKind::Lambda(func) => {
      let shadowed = func.params.iter().any(|p| p.sym == *sym && p.idx == idx)
        || func.rest_param.as_ref().is_some_and(|p| p.sym == *sym && p.idx == idx);
      !shadowed && exprs_reset_local(&func.body, sym, idx)
    }
    TypedExprKind::JsHostBoundary(op) => {
      let mut found = false;
      op.for_each_child(|child| {
        if !found && expr_resets_local(child, sym, idx) {
          found = true;
        }
      });
      found
    }
  }
}

fn propagate_literal_in_exprs(
  exprs: &mut [TypedExpr],
  sym: &Arc<str>,
  idx: u16,
  lit: &TypedLiteral,
  expected_ty: &Arc<CalcitTypeAnnotation>,
) -> usize {
  exprs
    .iter_mut()
    .map(|e| propagate_literal_in_expr(e, sym, idx, lit, expected_ty))
    .sum()
}

fn propagate_literal_in_expr(
  expr: &mut TypedExpr,
  sym: &Arc<str>,
  idx: u16,
  lit: &TypedLiteral,
  expected_ty: &Arc<CalcitTypeAnnotation>,
) -> usize {
  match &mut expr.kind {
    TypedExprKind::Local { sym: s, idx: i } => {
      if s == sym && *i == idx && expr.ty == *expected_ty && literal_fits_expr_ty(lit, expr.ty.as_ref()) {
        expr.kind = TypedExprKind::Literal(lit.clone());
        return 1;
      }
      0
    }
    TypedExprKind::Let { binding, init, body } => {
      let mut count = propagate_literal_in_expr(init, sym, idx, lit, expected_ty);
      if !(binding.sym == *sym && binding.idx == idx) {
        count += propagate_literal_in_exprs(body, sym, idx, lit, expected_ty);
      }
      count
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      propagate_literal_in_expr(cond, sym, idx, lit, expected_ty)
        + propagate_literal_in_expr(then_branch, sym, idx, lit, expected_ty)
        + propagate_literal_in_expr(else_branch, sym, idx, lit, expected_ty)
    }
    TypedExprKind::Recur(items)
    | TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::CallDirect { args: items, .. }
    | TypedExprKind::CallProc { args: items, .. }
    | TypedExprKind::EnumConstruct { payloads: items, .. } => propagate_literal_in_exprs(items, sym, idx, lit, expected_ty),
    TypedExprKind::CallDynamic { callee, args } => {
      propagate_literal_in_expr(callee, sym, idx, lit, expected_ty) + propagate_literal_in_exprs(args, sym, idx, lit, expected_ty)
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      propagate_literal_in_expr(receiver, sym, idx, lit, expected_ty) + propagate_literal_in_exprs(args, sym, idx, lit, expected_ty)
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      propagate_literal_in_expr(trait_ref, sym, idx, lit, expected_ty)
        + propagate_literal_in_expr(receiver, sym, idx, lit, expected_ty)
        + propagate_literal_in_exprs(args, sym, idx, lit, expected_ty)
    }
    TypedExprKind::StructConstruct { fields, .. } => fields
      .iter_mut()
      .map(|(_, v)| propagate_literal_in_expr(v, sym, idx, lit, expected_ty))
      .sum(),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => propagate_literal_in_expr(target, sym, idx, lit, expected_ty),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      propagate_literal_in_expr(target, sym, idx, lit, expected_ty)
        + updates
          .iter_mut()
          .map(|u| propagate_literal_in_expr(&mut u.value, sym, idx, lit, expected_ty))
          .sum::<usize>()
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter_mut()
      .map(|(k, v)| propagate_literal_in_expr(k, sym, idx, lit, expected_ty) + propagate_literal_in_expr(v, sym, idx, lit, expected_ty))
      .sum(),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      let mut count = propagate_literal_in_expr(scrutinee, sym, idx, lit, expected_ty);
      for arm in arms {
        let shadowed = match &arm.pattern {
          TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| b.sym == *sym && b.idx == idx),
          TypedMatchPattern::Wildcard => false,
        };
        if !shadowed {
          count += propagate_literal_in_expr(&mut arm.body, sym, idx, lit, expected_ty);
        }
      }
      count
    }
    TypedExprKind::Lambda(func) => {
      let shadowed = func.params.iter().any(|p| p.sym == *sym && p.idx == idx)
        || func.rest_param.as_ref().is_some_and(|p| p.sym == *sym && p.idx == idx);
      if shadowed {
        0
      } else {
        propagate_literal_in_exprs(&mut func.body, sym, idx, lit, expected_ty)
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      propagate_literal_in_expr(target, sym, idx, lit, expected_ty) + propagate_literal_in_expr(value, sym, idx, lit, expected_ty)
    }
    TypedExprKind::JsHostBoundary(op) => {
      let mut count = 0;
      op.for_each_child_mut(&mut |child: &mut TypedExpr| {
        count += propagate_literal_in_expr(child, sym, idx, lit, expected_ty);
      });
      count
    }
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => 0,
  }
}

fn binding_shadows_copy(binding: &crate::typed_ir::TypedParam, sym: &Arc<str>, idx: u16, src_sym: &Arc<str>, src_idx: u16) -> bool {
  (binding.sym == *sym && binding.idx == idx) || binding.idx == src_idx || binding.sym == *src_sym
}

fn propagate_local_copy_in_exprs(
  exprs: &mut [TypedExpr],
  sym: &Arc<str>,
  idx: u16,
  src_sym: &Arc<str>,
  src_idx: u16,
  expected_ty: &Arc<CalcitTypeAnnotation>,
) -> usize {
  exprs
    .iter_mut()
    .map(|e| propagate_local_copy_in_expr(e, sym, idx, src_sym, src_idx, expected_ty))
    .sum()
}

fn propagate_local_copy_in_expr(
  expr: &mut TypedExpr,
  sym: &Arc<str>,
  idx: u16,
  src_sym: &Arc<str>,
  src_idx: u16,
  expected_ty: &Arc<CalcitTypeAnnotation>,
) -> usize {
  match &mut expr.kind {
    TypedExprKind::Local { sym: s, idx: i } => {
      if s == sym && *i == idx && expr.ty == *expected_ty {
        *s = src_sym.clone();
        *i = src_idx;
        return 1;
      }
      0
    }
    TypedExprKind::Let { binding, init, body } => {
      let mut count = propagate_local_copy_in_expr(init, sym, idx, src_sym, src_idx, expected_ty);
      if !binding_shadows_copy(binding, sym, idx, src_sym, src_idx) {
        count += propagate_local_copy_in_exprs(body, sym, idx, src_sym, src_idx, expected_ty);
      }
      count
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      propagate_local_copy_in_expr(cond, sym, idx, src_sym, src_idx, expected_ty)
        + propagate_local_copy_in_expr(then_branch, sym, idx, src_sym, src_idx, expected_ty)
        + propagate_local_copy_in_expr(else_branch, sym, idx, src_sym, src_idx, expected_ty)
    }
    TypedExprKind::Recur(items)
    | TypedExprKind::Do(items)
    | TypedExprKind::ListLiteral { elements: items, .. }
    | TypedExprKind::TupleLiteral { elements: items }
    | TypedExprKind::SetLiteral { elements: items, .. }
    | TypedExprKind::CallDirect { args: items, .. }
    | TypedExprKind::CallProc { args: items, .. }
    | TypedExprKind::EnumConstruct { payloads: items, .. } => {
      propagate_local_copy_in_exprs(items, sym, idx, src_sym, src_idx, expected_ty)
    }
    TypedExprKind::CallDynamic { callee, args } => {
      propagate_local_copy_in_expr(callee, sym, idx, src_sym, src_idx, expected_ty)
        + propagate_local_copy_in_exprs(args, sym, idx, src_sym, src_idx, expected_ty)
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      propagate_local_copy_in_expr(receiver, sym, idx, src_sym, src_idx, expected_ty)
        + propagate_local_copy_in_exprs(args, sym, idx, src_sym, src_idx, expected_ty)
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      propagate_local_copy_in_expr(trait_ref, sym, idx, src_sym, src_idx, expected_ty)
        + propagate_local_copy_in_expr(receiver, sym, idx, src_sym, src_idx, expected_ty)
        + propagate_local_copy_in_exprs(args, sym, idx, src_sym, src_idx, expected_ty)
    }
    TypedExprKind::StructConstruct { fields, .. } => fields
      .iter_mut()
      .map(|(_, v)| propagate_local_copy_in_expr(v, sym, idx, src_sym, src_idx, expected_ty))
      .sum(),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => propagate_local_copy_in_expr(target, sym, idx, src_sym, src_idx, expected_ty),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      propagate_local_copy_in_expr(target, sym, idx, src_sym, src_idx, expected_ty)
        + updates
          .iter_mut()
          .map(|u| propagate_local_copy_in_expr(&mut u.value, sym, idx, src_sym, src_idx, expected_ty))
          .sum::<usize>()
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter_mut()
      .map(|(k, v)| {
        propagate_local_copy_in_expr(k, sym, idx, src_sym, src_idx, expected_ty)
          + propagate_local_copy_in_expr(v, sym, idx, src_sym, src_idx, expected_ty)
      })
      .sum(),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      let mut count = propagate_local_copy_in_expr(scrutinee, sym, idx, src_sym, src_idx, expected_ty);
      for arm in arms {
        let shadowed = match &arm.pattern {
          TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| binding_shadows_copy(b, sym, idx, src_sym, src_idx)),
          TypedMatchPattern::Wildcard => false,
        };
        if !shadowed {
          count += propagate_local_copy_in_expr(&mut arm.body, sym, idx, src_sym, src_idx, expected_ty);
        }
      }
      count
    }
    TypedExprKind::Lambda(func) => {
      let shadowed = func
        .params
        .iter()
        .chain(func.rest_param.iter())
        .any(|p| binding_shadows_copy(p, sym, idx, src_sym, src_idx));
      if shadowed {
        0
      } else {
        propagate_local_copy_in_exprs(&mut func.body, sym, idx, src_sym, src_idx, expected_ty)
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      propagate_local_copy_in_expr(target, sym, idx, src_sym, src_idx, expected_ty)
        + propagate_local_copy_in_expr(value, sym, idx, src_sym, src_idx, expected_ty)
    }
    TypedExprKind::JsHostBoundary(op) => {
      let mut count = 0;
      op.for_each_child_mut(&mut |child: &mut TypedExpr| {
        count += propagate_local_copy_in_expr(child, sym, idx, src_sym, src_idx, expected_ty);
      });
      count
    }
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => 0,
  }
}

// ---------------------------------------------------------------------------
// Effect-driven purity & totality analysis
// ---------------------------------------------------------------------------

/// Compute the set of top-level functions in `program` that are provably pure
/// and terminating (no `:state` / `:io` / `:js-ffi`, no FFI/WASM import,
/// non-async, no `recur`, non-recursive, and body composed solely of provably
/// pure total expressions).
fn compute_provably_pure_defs(program: &TypedProgram) -> HashSet<(Arc<str>, Arc<str>)> {
  let mut memo: HashMap<(Arc<str>, Arc<str>), bool> = HashMap::new();
  let mut visiting: HashSet<(Arc<str>, Arc<str>)> = HashSet::new();

  for (ns, module) in &program.modules {
    for def_name in module.defs.keys() {
      let key = (ns.clone(), def_name.clone());
      check_def_purity(&key, program, &mut memo, &mut visiting);
    }
  }

  memo.into_iter().filter_map(|(k, is_pure)| is_pure.then_some(k)).collect()
}

fn check_def_purity(
  key: &(Arc<str>, Arc<str>),
  program: &TypedProgram,
  memo: &mut HashMap<(Arc<str>, Arc<str>), bool>,
  visiting: &mut HashSet<(Arc<str>, Arc<str>)>,
) -> bool {
  if let Some(&cached) = memo.get(key) {
    return cached;
  }
  if !visiting.insert(key.clone()) {
    // Recursive or mutually-recursive cycle: not provably terminating.
    return false;
  }

  let is_pure = program.modules.get(&key.0).and_then(|m| m.defs.get(&key.1)).is_some_and(|def| {
    if def.effects != TypedEffects::default() {
      return false;
    }
    match &def.kind {
      TypedDefKind::Function(func) => {
        func.export_kind == TypedExportKind::Normal
          && !func.is_async
          && func.body.iter().all(|e| is_pure_expr_with_program(e, program, memo, visiting))
      }
      TypedDefKind::Const(init) => is_pure_expr_with_program(init, program, memo, visiting),
      _ => false,
    }
  });

  visiting.remove(key);
  memo.insert(key.clone(), is_pure);
  is_pure
}

trait PurityResolver {
  fn is_pure_global_ref(&mut self, ns: &Arc<str>, def: &Arc<str>) -> bool;
  fn is_pure_direct_call(&mut self, ns: &Arc<str>, def: &Arc<str>) -> bool;
}

fn is_pure_expr_with(expr: &TypedExpr, resolver: &mut impl PurityResolver) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_) | TypedExprKind::Local { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Lambda(_) => true,
    TypedExprKind::GlobalRef { ns, def, .. } => resolver.is_pure_global_ref(ns, def),
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. }
    | TypedExprKind::Do(elements)
    | TypedExprKind::EnumConstruct { payloads: elements, .. } => elements.iter().all(|e| is_pure_expr_with(e, resolver)),
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .all(|(k, v)| is_pure_expr_with(k, resolver) && is_pure_expr_with(v, resolver)),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().all(|(_, v)| is_pure_expr_with(v, resolver)),
    TypedExprKind::StructFieldGet { target, .. } | TypedExprKind::TupleNth { tuple: target, .. } => is_pure_expr_with(target, resolver),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      is_pure_expr_with(target, resolver) && updates.iter().all(|u| is_pure_expr_with(&u.value, resolver))
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } | TypedExprKind::AnyDowncast { boxed: value, .. } => {
      is_pure_expr_with(value, resolver)
    }
    TypedExprKind::Let { init, body, .. } => is_pure_expr_with(init, resolver) && body.iter().all(|e| is_pure_expr_with(e, resolver)),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => is_pure_expr_with(cond, resolver) && is_pure_expr_with(then_branch, resolver) && is_pure_expr_with(else_branch, resolver),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      is_pure_expr_with(scrutinee, resolver) && arms.iter().all(|arm| is_pure_expr_with(&arm.body, resolver))
    }
    TypedExprKind::CallProc { proc, args } => is_pure_total_proc(*proc, args) && args.iter().all(|a| is_pure_expr_with(a, resolver)),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if !args.iter().all(|a| is_pure_expr_with(a, resolver)) {
        return false;
      }
      if callee_ns.as_ref() == CORE_NS && is_pure_total_core_call(callee_def.as_ref(), args) {
        return true;
      }
      resolver.is_pure_direct_call(callee_ns, callee_def)
    }
    TypedExprKind::CallDynamic { .. }
    | TypedExprKind::CallMethod { .. }
    | TypedExprKind::TraitCall { .. }
    | TypedExprKind::Recur(_)
    | TypedExprKind::ResetRef { .. }
    | TypedExprKind::JsHostBoundary(_)
    | TypedExprKind::Opaque(_) => false,
  }
}

struct ProgramPurityResolver<'a> {
  program: &'a TypedProgram,
  memo: &'a mut HashMap<(Arc<str>, Arc<str>), bool>,
  visiting: &'a mut HashSet<(Arc<str>, Arc<str>)>,
}

impl PurityResolver for ProgramPurityResolver<'_> {
  fn is_pure_global_ref(&mut self, ns: &Arc<str>, def: &Arc<str>) -> bool {
    match self.program.modules.get(ns).and_then(|m| m.defs.get(def)) {
      Some(d) if matches!(d.kind, TypedDefKind::Const(_)) => {
        d.effects == TypedEffects::default() && check_def_purity(&(ns.clone(), def.clone()), self.program, self.memo, self.visiting)
      }
      _ => true,
    }
  }

  fn is_pure_direct_call(&mut self, ns: &Arc<str>, def: &Arc<str>) -> bool {
    check_def_purity(&(ns.clone(), def.clone()), self.program, self.memo, self.visiting)
  }
}

struct PrecomputedPurityResolver<'a> {
  pure_fns: &'a HashSet<(Arc<str>, Arc<str>)>,
  impure_consts: &'a HashSet<(Arc<str>, Arc<str>)>,
}

impl PurityResolver for PrecomputedPurityResolver<'_> {
  fn is_pure_global_ref(&mut self, ns: &Arc<str>, def: &Arc<str>) -> bool {
    !self.impure_consts.contains(&(ns.clone(), def.clone()))
  }

  fn is_pure_direct_call(&mut self, ns: &Arc<str>, def: &Arc<str>) -> bool {
    self.pure_fns.contains(&(ns.clone(), def.clone()))
  }
}

fn is_pure_expr_with_program(
  expr: &TypedExpr,
  program: &TypedProgram,
  memo: &mut HashMap<(Arc<str>, Arc<str>), bool>,
  visiting: &mut HashSet<(Arc<str>, Arc<str>)>,
) -> bool {
  let mut resolver = ProgramPurityResolver { program, memo, visiting };
  is_pure_expr_with(expr, &mut resolver)
}

pub(super) fn is_pure_expr_with_impure_consts(
  expr: &TypedExpr,
  pure_fns: &HashSet<(Arc<str>, Arc<str>)>,
  impure_consts: &HashSet<(Arc<str>, Arc<str>)>,
) -> bool {
  let mut resolver = PrecomputedPurityResolver { pure_fns, impure_consts };
  is_pure_expr_with(expr, &mut resolver)
}

fn is_nonzero_finite_literal(expr: &TypedExpr) -> bool {
  as_finite_number(expr).is_some_and(|n| n != 0.0)
}

fn is_bit_operand_literal(expr: &TypedExpr) -> bool {
  as_finite_number(expr).is_some_and(|n| n.fract() == 0.0 && n >= i32::MIN as f64 && n <= u32::MAX as f64)
}

fn is_pure_total_proc(proc: CalcitProc, args: &[TypedExpr]) -> bool {
  use CalcitProc::*;
  match proc {
    NativeAdd | NativeMinus | NativeMultiply | Round | Floor | Ceil | Sin | Cos | NativeNumberFract | NativeEquals | NativeLessThan
    | NativeGreaterThan | Not | Identical | NativeCompare | NilQuestion | BoolQuestion | NumberQuestion | StringQuestion
    | TagQuestion | SymbolQuestion | ListQuestion | NativeListQ | MapQuestion | SetQuestion => true,
    BitAnd | BitOr | BitXor | BitNot | BitShl | BitShr | BitUshr | BitImul => {
      !args.is_empty() && args.iter().all(is_bit_operand_literal)
    }
    EnumQuestion
    | StructQuestion
    | FnQuestion
    | IsInteger
    | IsBlank
    | NativeStrEmpty
    | NativeListEmpty
    | NativeMapEmpty
    | NativeNumberFits
    | StartsWith
    | EndsWith
    | NativeStrContains
    | NativeStrIncludes
    | NativeListContains
    | NativeListIncludes
    | NativeMapContains
    | NativeMapIncludes
    | NativeStrConcat
    | NativeStr
    | TurnString
    | Trim
    | NativeStrCount
    | NativeStrUtf8ByteCount
    | NativeStrCompare
    | NativeStrReplace
    | NativeStrEscape
    | NativeStrFindIndex
    | NativeStrPadLeft
    | NativeStrPadRight
    | NativeStrFirst
    | NativeStrRest
    | List
    | NativeMap
    | NativeListCount
    | NativeMapCount
    | NativeBufferCount
    | NativeBufferFromUtf8
    | NativeBufferFromBytes
    | NativeBufferToBytes
    | NativeBufferGet
    | NativeBufferSlice
    | NativeBufferConcat
    | NativeListReverse
    | NativeListConcat
    | NativeListAppend
    | NativeListPrepend
    | NativeListDistinct
    | NativeListToSet
    | NativeMapGet
    | NativeMapAssoc
    | NativeMapDissoc
    | NativeMapToList
    | NativeMerge
    | TypeOf
    | NativeHash
    | TurnTag
    | TurnSymbol => true,
    NativeDivide => args.len() == 2 && is_nonzero_finite_literal(&args[1]),
    NativeNumberRem => args.len() == 2 && as_safe_int(&args[0]).is_some() && as_safe_int(&args[1]).is_some_and(|b| b != 0),
    _ => false,
  }
}

/// Non-proc `calcit.core` definitions that are provably pure and total
/// (effect-free, non-throwing, terminating) for dead-code elimination.
///
/// Builtin `CalcitProc` names are routed through [`is_pure_total_proc`] instead
/// of being duplicated here. A unit test verifies every entry against
/// `calcit-core.cirru` metadata so retired or effectful defs cannot drift in.
const PURE_TOTAL_CORE_DEFS: &[&str] = &[
  "+",
  "-",
  "*",
  "=",
  "not=",
  "/=",
  "<",
  "<=",
  "&<=",
  ">",
  ">=",
  "&>=",
  "str",
  "str-spaced",
  "strip-prefix",
  "strip-suffix",
  "str-find-index",
  "to-string",
  "count",
  "empty?",
  "non-nil?",
  "ref?",
  "buffer?",
  "hash",
  "compare",
  "min",
  "max",
  "&min",
  "&max",
  "option:some?",
  "option:none?",
  "option:unwrap-or",
  "result:ok?",
  "result:err?",
  "result:unwrap-or",
  "result:ok",
  "result:err",
  "fs:path",
  "fs-path:to-string",
  "contains-field?",
  "contains-index?",
  "concat",
  "distinct",
  "map-entries",
  "select-keys",
  "merge",
  "include",
  "exclude",
  "union",
  "difference",
  "intersection",
];

fn is_pure_total_core_call(def: &str, args: &[TypedExpr]) -> bool {
  if let Ok(proc) = def.parse::<CalcitProc>() {
    return is_pure_total_proc(proc, args);
  }
  if def == "/" {
    return match args {
      [x] => is_nonzero_finite_literal(x),
      [_, rest @ ..] if !rest.is_empty() => rest.iter().all(is_nonzero_finite_literal),
      _ => false,
    };
  }
  PURE_TOTAL_CORE_DEFS.contains(&def)
}

#[cfg(test)]
mod tests {
  use std::cell::RefCell;
  use std::collections::{BTreeMap, HashSet};
  use std::sync::Arc;

  use crate::calcit::{CalcitFnTypeAnnotation, CalcitProc, CalcitTypeAnnotation, SchemaKind};
  use crate::call_stack::CallStackList;
  use crate::program;
  use crate::runner::preprocess;
  use crate::typed_ir::{
    TypedDef, TypedDefKind, TypedEffects, TypedExportKind, TypedExpr, TypedExprKind, TypedFn, TypedJsHostOp, TypedLiteral, TypedModule,
    TypedParam, TypedProgram, lower_compiled_program,
  };
  use crate::typed_ir_lint::verify_typed_program;

  use super::{TypedIrOptStats, optimize_typed_program};

  fn num_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Number)
  }

  fn bool_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Bool)
  }

  fn str_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::String)
  }

  fn unit_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Unit)
  }

  fn never_ty() -> Arc<CalcitTypeAnnotation> {
    Arc::new(CalcitTypeAnnotation::Never)
  }

  fn num_lit(n: f64) -> TypedExpr {
    TypedExpr::new(num_ty(), TypedExprKind::Literal(TypedLiteral::Number(n)))
  }

  fn bool_lit(b: bool) -> TypedExpr {
    TypedExpr::new(bool_ty(), TypedExprKind::Literal(TypedLiteral::Bool(b)))
  }

  fn str_lit(s: &str) -> TypedExpr {
    TypedExpr::new(str_ty(), TypedExprKind::Literal(TypedLiteral::Str(Arc::from(s))))
  }

  fn fn_schema(
    arg_types: Vec<Arc<CalcitTypeAnnotation>>,
    return_type: Arc<CalcitTypeAnnotation>,
    features: &[&str],
  ) -> Arc<CalcitTypeAnnotation> {
    let feature_set = features.iter().map(|f| cirru_edn::EdnTag::new(*f)).collect();
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
      open_reason: Default::default(),
      cases: Default::default(),
      guard: None,
      runtime_arity: None,
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      arg_types,
      return_type,
      fn_kind: SchemaKind::Fn,
      rest_type: None,
      features: Arc::new(feature_set),
    })))
  }

  fn make_fn_def(
    ns: &str,
    name: &str,
    params: Vec<TypedParam>,
    return_ty: Arc<CalcitTypeAnnotation>,
    effects: TypedEffects,
    features: &[&str],
    body: Vec<TypedExpr>,
  ) -> TypedDef {
    let arg_types = params.iter().map(|p| p.ty.clone()).collect();
    TypedDef {
      ns: Arc::from(ns),
      name: Arc::from(name),
      schema: fn_schema(arg_types, return_ty.clone(), features),
      effects,
      kind: TypedDefKind::Function(TypedFn {
        params,
        rest_param: None,
        return_ty,
        body,
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    }
  }

  fn single_module_program(ns: &str, defs: Vec<TypedDef>) -> TypedProgram {
    let mut def_map = BTreeMap::new();
    for def in defs {
      def_map.insert(def.name.clone(), def);
    }
    let mut modules = BTreeMap::new();
    modules.insert(
      Arc::from(ns),
      TypedModule {
        namespace: Arc::from(ns),
        defs: def_map,
      },
    );
    TypedProgram {
      modules,
      external_schemas: BTreeMap::new(),
    }
  }

  fn fn_body<'a>(program: &'a TypedProgram, ns: &str, name: &str) -> &'a [TypedExpr] {
    match &program.modules[ns].defs[name].kind {
      TypedDefKind::Function(f) => &f.body,
      other => panic!("expected Function def for {ns}/{name}, got {other:?}"),
    }
  }

  fn compile_and_lower_snapshot(snapshot_text: &str, ns: &str, defs: &[&str]) -> TypedProgram {
    let _guard = program::lock_program_test_state();
    let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
    let mut snap = crate::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = crate::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
    preprocess::set_project_namespaces(&project_ns);
    let extracted = program::extract_program_data(&snap).expect("extract program data");
    *program::PROGRAM_CODE_DATA.write().expect("write program data") = extracted;
    let core_warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(
      crate::calcit::CORE_NS,
      crate::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    for def in defs {
      preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
        .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
    }
    let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    let lowered = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("clear program data");
      *data = Default::default();
    }
    lowered
  }

  #[test]
  fn folds_pure_scalar_arithmetic_comparisons_booleans_and_strings() {
    // (+ (* 2 3) (/ 10 2)) => 11.0
    let arith = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeAdd,
        args: vec![
          TypedExpr::new(
            num_ty(),
            TypedExprKind::CallProc {
              proc: CalcitProc::NativeMultiply,
              args: vec![num_lit(2.0), num_lit(3.0)],
            },
          ),
          TypedExpr::new(
            num_ty(),
            TypedExprKind::CallProc {
              proc: CalcitProc::NativeDivide,
              args: vec![num_lit(10.0), num_lit(2.0)],
            },
          ),
        ],
      },
    );

    // (not (<= 5 3)) => true
    let cmp_bool = TypedExpr::new(
      bool_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::Not,
        args: vec![TypedExpr::new(
          bool_ty(),
          TypedExprKind::CallDirect {
            callee_ns: Arc::from("calcit.core"),
            callee_def: Arc::from("<="),
            args: vec![num_lit(5.0), num_lit(3.0)],
          },
        )],
      },
    );

    // (&str:concat "hello, " "world") => "hello, world"
    let str_cat = TypedExpr::new(
      str_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeStrConcat,
        args: vec![str_lit("hello, "), str_lit("world")],
      },
    );

    let mut program = single_module_program(
      "demo.opt",
      vec![
        make_fn_def("demo.opt", "arith", vec![], num_ty(), TypedEffects::default(), &[], vec![arith]),
        make_fn_def("demo.opt", "cmp", vec![], bool_ty(), TypedEffects::default(), &[], vec![cmp_bool]),
        make_fn_def("demo.opt", "greet", vec![], str_ty(), TypedEffects::default(), &[], vec![str_cat]),
      ],
    );

    let stats = optimize_typed_program(&mut program);
    assert_eq!(stats.folded_constants, 6);
    assert_eq!(stats.eliminated_branches, 0);
    assert_eq!(stats.eliminated_pure_lets, 0);

    assert!(matches!(
      fn_body(&program, "demo.opt", "arith")[0].kind,
      TypedExprKind::Literal(TypedLiteral::Number(n)) if (n - 11.0).abs() < f64::EPSILON
    ));
    assert!(matches!(
      fn_body(&program, "demo.opt", "cmp")[0].kind,
      TypedExprKind::Literal(TypedLiteral::Bool(true))
    ));
    assert!(matches!(
      &fn_body(&program, "demo.opt", "greet")[0].kind,
      TypedExprKind::Literal(TypedLiteral::Str(s)) if s.as_ref() == "hello, world"
    ));

    verify_typed_program(&program).expect("post-opt CoreLint must pass");
  }

  #[test]
  fn never_folds_division_by_zero_or_non_finite_traps() {
    let div_zero_proc = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeDivide,
        args: vec![num_lit(10.0), num_lit(0.0)],
      },
    );
    let div_zero_core = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallDirect {
        callee_ns: Arc::from("calcit.core"),
        callee_def: Arc::from("/"),
        args: vec![num_lit(1.0), num_lit(0.0)],
      },
    );
    let overflow_mul = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeMultiply,
        args: vec![num_lit(1e308), num_lit(10.0)],
      },
    );

    let mut program = single_module_program(
      "demo.trap",
      vec![
        make_fn_def(
          "demo.trap",
          "div-proc",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![div_zero_proc],
        ),
        make_fn_def(
          "demo.trap",
          "div-core",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![div_zero_core],
        ),
        make_fn_def(
          "demo.trap",
          "overflow",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![overflow_mul],
        ),
      ],
    );

    let stats = optimize_typed_program(&mut program);
    assert_eq!(stats, TypedIrOptStats::default());
    assert!(matches!(
      fn_body(&program, "demo.trap", "div-proc")[0].kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeDivide,
        ..
      }
    ));
    assert!(matches!(
      fn_body(&program, "demo.trap", "div-core")[0].kind,
      TypedExprKind::CallDirect { .. }
    ));
    assert!(matches!(
      fn_body(&program, "demo.trap", "overflow")[0].kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeMultiply,
        ..
      }
    ));

    verify_typed_program(&program).expect("post-opt CoreLint must pass");
  }

  #[test]
  fn eliminates_dead_if_branches_preserving_never_and_types() {
    // if (= (+ 1 2) 3) 42 (raise "unreachable") => 42
    let live_value_if = TypedExpr::new(
      num_ty(),
      TypedExprKind::If {
        cond: Box::new(TypedExpr::new(
          bool_ty(),
          TypedExprKind::CallProc {
            proc: CalcitProc::NativeEquals,
            args: vec![
              TypedExpr::new(
                num_ty(),
                TypedExprKind::CallProc {
                  proc: CalcitProc::NativeAdd,
                  args: vec![num_lit(1.0), num_lit(2.0)],
                },
              ),
              num_lit(3.0),
            ],
          },
        )),
        then_branch: Box::new(num_lit(42.0)),
        else_branch: Box::new(TypedExpr::new(
          never_ty(),
          TypedExprKind::CallProc {
            proc: CalcitProc::Raise,
            args: vec![str_lit("unreachable")],
          },
        )),
      },
    );

    // if false 42 (raise "boom") => (raise "boom") with Never type preserved
    let live_never_if = TypedExpr::new(
      num_ty(),
      TypedExprKind::If {
        cond: Box::new(bool_lit(false)),
        then_branch: Box::new(num_lit(42.0)),
        else_branch: Box::new(TypedExpr::new(
          never_ty(),
          TypedExprKind::CallProc {
            proc: CalcitProc::Raise,
            args: vec![str_lit("boom")],
          },
        )),
      },
    );

    let mut program = single_module_program(
      "demo.branch",
      vec![
        make_fn_def(
          "demo.branch",
          "pick-live",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![live_value_if],
        ),
        make_fn_def(
          "demo.branch",
          "pick-never",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![live_never_if],
        ),
      ],
    );

    let stats = optimize_typed_program(&mut program);
    assert_eq!(stats.folded_constants, 2);
    assert_eq!(stats.eliminated_branches, 2);

    assert!(matches!(
      fn_body(&program, "demo.branch", "pick-live")[0].kind,
      TypedExprKind::Literal(TypedLiteral::Number(n)) if (n - 42.0).abs() < f64::EPSILON
    ));
    let never_expr = &fn_body(&program, "demo.branch", "pick-never")[0];
    assert!(matches!(never_expr.ty.as_ref(), CalcitTypeAnnotation::Never));
    assert!(matches!(
      never_expr.kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::Raise,
        ..
      }
    ));

    verify_typed_program(&program).expect("post-opt CoreLint must pass");
  }

  #[test]
  fn eliminates_pure_unused_lets_including_cascading_and_pure_helpers() {
    let pure_helper = make_fn_def(
      "demo.dce",
      "pure-add",
      vec![
        TypedParam {
          sym: Arc::from("a"),
          idx: 0,
          ty: num_ty(),
        },
        TypedParam {
          sym: Arc::from("b"),
          idx: 1,
          ty: num_ty(),
        },
      ],
      num_ty(),
      TypedEffects::default(),
      &[],
      vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::CallProc {
          proc: CalcitProc::NativeAdd,
          args: vec![
            TypedExpr::new(
              num_ty(),
              TypedExprKind::Local {
                sym: Arc::from("a"),
                idx: 0,
              },
            ),
            TypedExpr::new(
              num_ty(),
              TypedExprKind::Local {
                sym: Arc::from("b"),
                idx: 1,
              },
            ),
          ],
        },
      )],
    );

    // let ((a (+ 1 2)) (b (pure-add a 3))) 99 => 99 (cascading DCE)
    let cascading = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("a"),
          idx: 0,
          ty: num_ty(),
        },
        init: Box::new(TypedExpr::new(
          num_ty(),
          TypedExprKind::CallProc {
            proc: CalcitProc::NativeAdd,
            args: vec![num_lit(1.0), num_lit(2.0)],
          },
        )),
        body: vec![TypedExpr::new(
          num_ty(),
          TypedExprKind::Let {
            binding: TypedParam {
              sym: Arc::from("b"),
              idx: 1,
              ty: num_ty(),
            },
            init: Box::new(TypedExpr::new(
              num_ty(),
              TypedExprKind::CallDirect {
                callee_ns: Arc::from("demo.dce"),
                callee_def: Arc::from("pure-add"),
                args: vec![
                  TypedExpr::new(
                    num_ty(),
                    TypedExprKind::Local {
                      sym: Arc::from("a"),
                      idx: 0,
                    },
                  ),
                  num_lit(3.0),
                ],
              },
            )),
            body: vec![num_lit(99.0)],
          },
        )],
      },
    );

    // Shadowing: let ((x 1)) (let ((x 2)) x) => outer x is unused and dropped, inner x kept.
    let shadowed = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("x"),
          idx: 0,
          ty: num_ty(),
        },
        init: Box::new(num_lit(1.0)),
        body: vec![TypedExpr::new(
          num_ty(),
          TypedExprKind::Let {
            binding: TypedParam {
              sym: Arc::from("x"),
              idx: 0,
              ty: num_ty(),
            },
            init: Box::new(num_lit(2.0)),
            body: vec![TypedExpr::new(
              num_ty(),
              TypedExprKind::Local {
                sym: Arc::from("x"),
                idx: 0,
              },
            )],
          },
        )],
      },
    );

    let mut program = single_module_program(
      "demo.dce",
      vec![
        pure_helper,
        make_fn_def(
          "demo.dce",
          "cascade",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![cascading],
        ),
        make_fn_def("demo.dce", "shadow", vec![], num_ty(), TypedEffects::default(), &[], vec![shadowed]),
      ],
    );

    let stats = optimize_typed_program(&mut program);
    assert_eq!(stats.folded_constants, 1);
    assert_eq!(stats.eliminated_pure_lets, 4);

    assert!(matches!(
      fn_body(&program, "demo.dce", "cascade")[0].kind,
      TypedExprKind::Literal(TypedLiteral::Number(n)) if (n - 99.0).abs() < f64::EPSILON
    ));
    // Outer shadowed `x = 1` is dropped and inner `let ((x 2)) x` propagates to `2.0`.
    assert!(matches!(
      fn_body(&program, "demo.dce", "shadow")[0].kind,
      TypedExprKind::Literal(TypedLiteral::Number(n)) if (n - 2.0).abs() < f64::EPSILON
    ));

    verify_typed_program(&program).expect("post-opt CoreLint must pass");
  }

  #[test]
  fn preserves_impure_unused_lets_for_io_state_raise_quit_js_ffi_and_div() {
    // 1. println (:io)
    let unused_println = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("_io"),
          idx: 0,
          ty: unit_ty(),
        },
        init: Box::new(TypedExpr::new(
          unit_ty(),
          TypedExprKind::CallDirect {
            callee_ns: Arc::from("calcit.core"),
            callee_def: Arc::from("println"),
            args: vec![str_lit("side-effect")],
          },
        )),
        body: vec![num_lit(1.0)],
      },
    );

    // 2. reset! (:state)
    let ref_ty = Arc::new(CalcitTypeAnnotation::Ref(num_ty(), Default::default()));
    let unused_reset = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("_st"),
          idx: 1,
          ty: num_ty(),
        },
        init: Box::new(TypedExpr::new(
          num_ty(),
          TypedExprKind::ResetRef {
            target: Box::new(TypedExpr::new(
              ref_ty.clone(),
              TypedExprKind::Local {
                sym: Arc::from("r"),
                idx: 0,
              },
            )),
            value: Box::new(num_lit(7.0)),
          },
        )),
        body: vec![num_lit(2.0)],
      },
    );

    // 3. raise (throwing)
    let unused_raise = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("_err"),
          idx: 0,
          ty: never_ty(),
        },
        init: Box::new(TypedExpr::new(
          never_ty(),
          TypedExprKind::CallProc {
            proc: CalcitProc::Raise,
            args: vec![str_lit("must not drop")],
          },
        )),
        body: vec![num_lit(3.0)],
      },
    );

    // 4. quit! (:io / process exit)
    let unused_quit = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("_q"),
          idx: 0,
          ty: unit_ty(),
        },
        init: Box::new(TypedExpr::new(
          unit_ty(),
          TypedExprKind::CallProc {
            proc: CalcitProc::Quit,
            args: vec![num_lit(1.0)],
          },
        )),
        body: vec![num_lit(4.0)],
      },
    );

    // 5. non-constant division (may trap on 0)
    let unused_div = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("_d"),
          idx: 1,
          ty: num_ty(),
        },
        init: Box::new(TypedExpr::new(
          num_ty(),
          TypedExprKind::CallProc {
            proc: CalcitProc::NativeDivide,
            args: vec![
              num_lit(10.0),
              TypedExpr::new(
                num_ty(),
                TypedExprKind::Local {
                  sym: Arc::from("d"),
                  idx: 0,
                },
              ),
            ],
          },
        )),
        body: vec![num_lit(5.0)],
      },
    );

    // 6. JS host boundary (:js-ffi)
    let unused_js = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("_js"),
          idx: 0,
          ty: str_ty(),
        },
        init: Box::new(TypedExpr::new(
          str_ty(),
          TypedExprKind::JsHostBoundary(TypedJsHostOp::RawCode(Arc::from("console.log('hi')"))),
        )),
        body: vec![num_lit(6.0)],
      },
    );

    let mut program = single_module_program(
      "demo.impure",
      vec![
        make_fn_def(
          "demo.impure",
          "keep-println",
          vec![],
          num_ty(),
          TypedEffects {
            io: true,
            ..Default::default()
          },
          &["io"],
          vec![unused_println],
        ),
        make_fn_def(
          "demo.impure",
          "keep-reset",
          vec![TypedParam {
            sym: Arc::from("r"),
            idx: 0,
            ty: ref_ty,
          }],
          num_ty(),
          TypedEffects {
            state: true,
            ..Default::default()
          },
          &["state"],
          vec![unused_reset],
        ),
        make_fn_def(
          "demo.impure",
          "keep-raise",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![unused_raise],
        ),
        make_fn_def(
          "demo.impure",
          "keep-quit",
          vec![],
          num_ty(),
          TypedEffects {
            io: true,
            ..Default::default()
          },
          &["io"],
          vec![unused_quit],
        ),
        make_fn_def(
          "demo.impure",
          "keep-div",
          vec![TypedParam {
            sym: Arc::from("d"),
            idx: 0,
            ty: num_ty(),
          }],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![unused_div],
        ),
        make_fn_def(
          "demo.impure",
          "keep-js",
          vec![],
          num_ty(),
          TypedEffects {
            js_ffi: true,
            ..Default::default()
          },
          &["js-ffi"],
          vec![unused_js],
        ),
      ],
    );

    let stats = optimize_typed_program(&mut program);
    assert_eq!(stats.eliminated_pure_lets, 0, "impure bindings must NEVER be eliminated");
    for name in ["keep-println", "keep-reset", "keep-raise", "keep-quit", "keep-div", "keep-js"] {
      assert!(
        matches!(fn_body(&program, "demo.impure", name)[0].kind, TypedExprKind::Let { .. }),
        "expected impure let to be preserved in {name}"
      );
    }

    // CoreLint passes on the portable definitions (exclude keep-js which intentionally has JsHostBoundary).
    program.modules.get_mut("demo.impure").unwrap().defs.remove("keep-js");
    verify_typed_program(&program).expect("post-opt CoreLint must pass");
  }

  #[test]
  fn end_to_end_lowered_snapshot_optimizes_and_passes_core_lint() {
    let snapshot = r#"{} (:package |opt-e2e)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.opt/main!) (:mode :native) (:reload-fn 'demo.opt/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.opt $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote $ ns demo.opt
      :defs $ {}
        |counter $ %{} :CodeEntry (:doc |)
          :code $ quote $ defref counter 0
        |compute $ %{} :CodeEntry (:doc |)
          :code $ quote $ defn compute ()
            fn-type $ Fn (-> Number)
            let
                unused $ + 10 20
              if (= (+ 2 3) 5)
                + 40 2
                - 0 1
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            fn-type $ Fn (-> Number) (:features :io :state)
            let
                _io $ get-env |HOME
                _st $ reset! counter (compute)
              deref counter
"#;

    let mut lowered = compile_and_lower_snapshot(snapshot, "demo.opt", &["counter", "compute", "main!"]);
    let stats = optimize_typed_program(&mut lowered);
    assert!(stats.folded_constants >= 3, "expected folded constants, got {stats:?}");
    assert!(stats.eliminated_branches >= 1, "expected dead branch eliminated, got {stats:?}");
    assert!(
      stats.eliminated_pure_lets >= 1,
      "expected pure unused let eliminated, got {stats:?}"
    );

    // `compute` should fold completely to `42.0`.
    assert!(matches!(
      fn_body(&lowered, "demo.opt", "compute")[0].kind,
      TypedExprKind::Literal(TypedLiteral::Number(n)) if (n - 42.0).abs() < f64::EPSILON
    ));
    // `main!` must retain its impure `println` and `reset!` lets.
    assert!(matches!(fn_body(&lowered, "demo.opt", "main!")[0].kind, TypedExprKind::Let { .. }));

    verify_typed_program(&lowered).expect("post-opt CoreLint must pass on lowered snapshot");
  }

  #[test]
  fn pure_total_core_and_proc_tables_match_core_snapshot_metadata() {
    use strum::IntoEnumIterator;

    let snapshot = crate::load_core_snapshot().expect("load core snapshot");
    let core = snapshot.files.get(crate::calcit::CORE_NS).expect("calcit.core file");

    let mut seen = HashSet::new();
    for &name in super::PURE_TOTAL_CORE_DEFS {
      assert!(seen.insert(name), "duplicate entry `{name}` in PURE_TOTAL_CORE_DEFS");
      assert!(
        name.parse::<CalcitProc>().is_err(),
        "PURE_TOTAL_CORE_DEFS entry `{name}` is already a CalcitProc and should be handled by is_pure_total_proc"
      );
      let entry = core
        .defs
        .get(name)
        .unwrap_or_else(|| panic!("PURE_TOTAL_CORE_DEFS entry `{name}` does not exist in calcit-core.cirru"));
      assert!(
        !crate::runner::preprocess::has_effect_tag(&entry.tags),
        "PURE_TOTAL_CORE_DEFS entry `{name}` declares effect tags in calcit-core.cirru: {:?}",
        entry.tags
      );
    }

    for proc in CalcitProc::iter() {
      if super::is_pure_total_proc(proc, &[]) {
        assert!(
          crate::runner::preprocess::proc_effect(&proc).is_none(),
          "pure-total proc `{proc}` must not declare a runtime effect in proc_effect"
        );
        if let Some(entry) = core.defs.get(proc.as_ref()) {
          assert!(
            !crate::runner::preprocess::has_effect_tag(&entry.tags),
            "pure-total proc `{proc}` declares effect tags in calcit-core.cirru: {:?}",
            entry.tags
          );
        }
      }
    }
  }

  fn count_list_hofs(expr: &TypedExpr) -> (usize, usize, usize) {
    let mut maps = 0usize;
    let mut filters = 0usize;
    let mut foldls = 0usize;
    match &expr.kind {
      TypedExprKind::CallMethod { receiver, method, args } => {
        match method.trim_start_matches(['.', ':']) {
          "map" => maps += 1,
          "filter" => filters += 1,
          "foldl" | "fold" | "reduce" => foldls += 1,
          _ => {}
        }
        let (m, f, fl) = count_list_hofs(receiver);
        maps += m;
        filters += f;
        foldls += fl;
        for a in args {
          let (m, f, fl) = count_list_hofs(a);
          maps += m;
          filters += f;
          foldls += fl;
        }
      }
      TypedExprKind::CallProc { proc, args } => {
        if *proc == CalcitProc::NativeListFoldl {
          foldls += 1;
        }
        for a in args {
          let (m, f, fl) = count_list_hofs(a);
          maps += m;
          filters += f;
          foldls += fl;
        }
      }
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        if callee_ns.as_ref() == crate::calcit::CORE_NS {
          match callee_def.as_ref() {
            "map" | "&list:map" => maps += 1,
            "filter" | "&list:filter" => filters += 1,
            "foldl" | "fold" | "reduce" | "&list:foldl" => foldls += 1,
            _ => {}
          }
        }
        for a in args {
          let (m, f, fl) = count_list_hofs(a);
          maps += m;
          filters += f;
          foldls += fl;
        }
      }
      TypedExprKind::Let { init, body, .. } => {
        let (m, f, fl) = count_list_hofs(init);
        maps += m;
        filters += f;
        foldls += fl;
        for e in body {
          let (m, f, fl) = count_list_hofs(e);
          maps += m;
          filters += f;
          foldls += fl;
        }
      }
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        for sub in [cond.as_ref(), then_branch.as_ref(), else_branch.as_ref()] {
          let (m, f, fl) = count_list_hofs(sub);
          maps += m;
          filters += f;
          foldls += fl;
        }
      }
      TypedExprKind::Do(xs)
      | TypedExprKind::Recur(xs)
      | TypedExprKind::ListLiteral { elements: xs, .. }
      | TypedExprKind::SetLiteral { elements: xs, .. }
      | TypedExprKind::TupleLiteral { elements: xs }
      | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
        for x in xs {
          let (m, f, fl) = count_list_hofs(x);
          maps += m;
          filters += f;
          foldls += fl;
        }
      }
      TypedExprKind::Lambda(func) => {
        for e in &func.body {
          let (m, f, fl) = count_list_hofs(e);
          maps += m;
          filters += f;
          foldls += fl;
        }
      }
      _ => {}
    }
    (maps, filters, foldls)
  }

  fn count_list_hofs_in_def(program: &TypedProgram, ns: &str, def_name: &str) -> (usize, usize, usize) {
    fn_body(program, ns, def_name).iter().fold((0, 0, 0), |(am, af, afl), e| {
      let (m, f, fl) = count_list_hofs(e);
      (am + m, af + f, afl + fl)
    })
  }

  #[test]
  fn stream_fusion_fuses_map_filter_foldl_pipelines_and_passes_core_lint() {
    let snapshot = r#"{} (:package |fusion-opt)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.fuse/three-stage) (:mode :native) (:reload-fn 'demo.fuse/three-stage)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.fuse $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote $ ns demo.fuse
      :defs $ {}
        |counter $ %{} :CodeEntry (:doc |)
          :code $ quote $ defref counter 0
        |map-map $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (List Number) (-> (List Number))
          :code $ quote $ defn map-map (xs)
            .map
              .map xs $ fn (x) (+ x 1)
              fn (y) (* y 2)
        |filter-filter $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (List Number) (-> (List Number))
          :code $ quote $ defn filter-filter (xs)
            .filter
              .filter xs $ fn (x) (> x 2)
              fn (y) (< y 10)
        |map-foldl $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (List Number) (-> Number)
          :code $ quote $ defn map-foldl (xs)
            .foldl
              .map xs $ fn (x) (* x 3)
              , 0
              fn (acc y) (+ acc y)
        |filter-foldl $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (List Number) (-> Number)
          :code $ quote $ defn filter-foldl (xs)
            .foldl
              .filter xs $ fn (x) (> x 0)
              , 10
              fn (acc y) (+ acc y)
        |three-stage $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (-> Number)
          :code $ quote $ defn three-stage ()
            let
                xs $ [] 1 2 3 4 5 6
              .foldl
                .map
                  .filter xs $ fn (x) (= (&number:rem x 2) 0)
                  fn (y) (+ (* y 3) 1)
                , 0
                fn (acc v) (+ acc v)
        |impure-init-skipped $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (List Number) (-> Number) (:features :state)
          :code $ quote $ defn impure-init-skipped (xs)
            .foldl
              .map xs $ fn (x) (+ x 1)
              reset! counter 100
              fn (acc y) (+ acc y)
"#;

    let mut lowered = compile_and_lower_snapshot(
      snapshot,
      "demo.fuse",
      &[
        "counter",
        "map-map",
        "filter-filter",
        "map-foldl",
        "filter-foldl",
        "three-stage",
        "impure-init-skipped",
      ],
    );
    let stats = optimize_typed_program(&mut lowered);
    assert!(stats.fused_pipelines >= 6, "expected >= 6 fusions, got {stats:?}");

    assert_eq!(count_list_hofs_in_def(&lowered, "demo.fuse", "map-map"), (1, 0, 0));
    assert_eq!(count_list_hofs_in_def(&lowered, "demo.fuse", "filter-filter"), (0, 1, 0));
    assert_eq!(count_list_hofs_in_def(&lowered, "demo.fuse", "map-foldl"), (0, 0, 1));
    assert_eq!(count_list_hofs_in_def(&lowered, "demo.fuse", "filter-foldl"), (0, 0, 1));
    assert_eq!(count_list_hofs_in_def(&lowered, "demo.fuse", "three-stage"), (0, 0, 1));
    assert_eq!(
      count_list_hofs_in_def(&lowered, "demo.fuse", "impure-init-skipped"),
      (1, 0, 1),
      "foldl with impure reset! init must not be fused"
    );

    let (_report, errors) = crate::typed_ir_lint::lint_typed_program(&lowered);
    assert!(errors.is_empty(), "post-fusion CoreLint failed: {errors:?}");
  }

  #[test]
  fn stream_fusion_unions_io_and_state_callback_features_and_passes_core_lint() {
    let list_num_ty = Arc::new(CalcitTypeAnnotation::List(num_ty()));
    let ref_num_ty = Arc::new(CalcitTypeAnnotation::Ref(num_ty(), Default::default()));

    // Inner map callback carries `:io` feature (calls `println`).
    let inner_cb = TypedExpr::new(
      fn_schema(vec![num_ty()], num_ty(), &["io"]),
      TypedExprKind::Lambda(TypedFn {
        params: vec![TypedParam {
          sym: Arc::from("x"),
          idx: 2,
          ty: num_ty(),
        }],
        rest_param: None,
        return_ty: num_ty(),
        body: vec![TypedExpr::new(
          num_ty(),
          TypedExprKind::Let {
            binding: TypedParam {
              sym: Arc::from("_io"),
              idx: 3,
              ty: unit_ty(),
            },
            init: Box::new(TypedExpr::new(
              unit_ty(),
              TypedExprKind::CallDirect {
                callee_ns: Arc::from(crate::calcit::CORE_NS),
                callee_def: Arc::from("println"),
                args: vec![str_lit("step")],
              },
            )),
            body: vec![TypedExpr::new(
              num_ty(),
              TypedExprKind::CallProc {
                proc: CalcitProc::NativeAdd,
                args: vec![
                  TypedExpr::new(
                    num_ty(),
                    TypedExprKind::Local {
                      sym: Arc::from("x"),
                      idx: 2,
                    },
                  ),
                  num_lit(1.0),
                ],
              },
            )],
          },
        )],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    );

    // Outer map callback carries `:state` feature (calls `reset!`).
    let outer_cb = TypedExpr::new(
      fn_schema(vec![num_ty()], num_ty(), &["state"]),
      TypedExprKind::Lambda(TypedFn {
        params: vec![TypedParam {
          sym: Arc::from("y"),
          idx: 4,
          ty: num_ty(),
        }],
        rest_param: None,
        return_ty: num_ty(),
        body: vec![TypedExpr::new(
          num_ty(),
          TypedExprKind::ResetRef {
            target: Box::new(TypedExpr::new(
              ref_num_ty.clone(),
              TypedExprKind::Local {
                sym: Arc::from("r"),
                idx: 1,
              },
            )),
            value: Box::new(TypedExpr::new(
              num_ty(),
              TypedExprKind::Local {
                sym: Arc::from("y"),
                idx: 4,
              },
            )),
          },
        )],
        export_kind: TypedExportKind::Normal,
        is_async: false,
      }),
    );

    let pipeline = TypedExpr::new(
      list_num_ty.clone(),
      TypedExprKind::CallMethod {
        receiver: Box::new(TypedExpr::new(
          list_num_ty.clone(),
          TypedExprKind::CallMethod {
            receiver: Box::new(TypedExpr::new(
              list_num_ty.clone(),
              TypedExprKind::Local {
                sym: Arc::from("xs"),
                idx: 0,
              },
            )),
            method: Arc::from("map"),
            args: vec![inner_cb],
          },
        )),
        method: Arc::from("map"),
        args: vec![outer_cb],
      },
    );

    let mut program = single_module_program(
      "demo.fx",
      vec![make_fn_def(
        "demo.fx",
        "run-effects",
        vec![
          TypedParam {
            sym: Arc::from("xs"),
            idx: 0,
            ty: list_num_ty.clone(),
          },
          TypedParam {
            sym: Arc::from("r"),
            idx: 1,
            ty: ref_num_ty,
          },
        ],
        list_num_ty,
        TypedEffects {
          io: true,
          state: true,
          js_ffi: false,
        },
        &["io", "state"],
        vec![pipeline],
      )],
    );

    let stats = optimize_typed_program(&mut program);
    assert_eq!(stats.fused_pipelines, 1);

    let body = &fn_body(&program, "demo.fx", "run-effects")[0];
    let TypedExprKind::CallMethod { args, .. } = &body.kind else {
      panic!("expected fused CallMethod(.map), got {:?}", body.kind);
    };
    let CalcitTypeAnnotation::Fn(sig) = args[0].ty.as_ref() else {
      panic!("expected Fn type on fused lambda, got {:?}", args[0].ty);
    };
    assert!(
      sig.features.iter().any(|f| f.ref_str() == "io"),
      "fused lambda must preserve :io feature, got {:?}",
      sig.features
    );
    assert!(
      sig.features.iter().any(|f| f.ref_str() == "state"),
      "fused lambda must preserve :state feature, got {:?}",
      sig.features
    );
    let TypedExprKind::Lambda(fused_fn) = &args[0].kind else {
      panic!("expected Lambda in fused map");
    };
    assert!(
      fused_fn.params[0].idx > 4,
      "fresh param idx must exceed max_local_idx_in_def (4), got {}",
      fused_fn.params[0].idx
    );

    let (_report, errors) = crate::typed_ir_lint::lint_typed_program(&program);
    assert!(errors.is_empty(), "post-fusion CoreLint failed: {errors:?}");
  }

  #[test]
  fn stream_fusion_inlines_single_use_let_bound_pipelines_and_preserves_multi_use() {
    let snapshot = r#"{} (:package |fusion-let-opt)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'demo.letfuse/let-pipeline) (:mode :native) (:reload-fn 'demo.letfuse/let-pipeline)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {}
    |demo.letfuse $ %{} :FileEntry
      :ns $ %{} :CodeEntry (:doc |)
        :code $ quote $ ns demo.letfuse
      :defs $ {}
        |counter $ %{} :CodeEntry (:doc |)
          :code $ quote $ defref counter 0
        |let-pipeline $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (List Number) (-> Number)
          :code $ quote $ defn let-pipeline (xs)
            let
                evens $ .filter xs $ fn (x) (= (&number:rem x 2) 0)
                mapped $ .map evens $ fn (x) (+ (* x 3) 1)
              .fold mapped 0 $ fn (acc x) (+ acc x)
        |let-pipeline-direct-fold $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (List Number) (-> Number)
          :code $ quote $ defn let-pipeline-direct-fold (xs)
            let
                evens $ .filter xs $ fn (x) (= (&number:rem x 2) 0)
                scale 3
                mapped $ .map evens $ fn (x) (+ (* x scale) 1)
                total $ fold mapped 0 $ fn (acc x) (+ acc x)
              * total 2
        |multi-use-not-fused $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (List Number) (-> Number)
          :code $ quote $ defn multi-use-not-fused (xs)
            let
                evens $ .filter xs $ fn (x) (= (&number:rem x 2) 0)
                a $ .fold evens 0 $ fn (acc x) (+ acc x)
                b $ .fold evens 1 $ fn (acc x) (* acc x)
              + a b
        |effect-barrier-not-crossed $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (List Number) (-> Number) (:features :state)
          :code $ quote $ defn effect-barrier-not-crossed (xs)
            let
                evens $ .filter xs $ fn (x) (> x 0)
                _ $ reset! counter 1
              .fold evens 0 $ fn (acc x) (+ acc x)
        |closure-capture-not-inlined $ %{} :CodeEntry (:doc |)
          :schema $ quote $ Fn (List Number) (-> (Fn (-> Number)))
          :code $ quote $ defn closure-capture-not-inlined (xs)
            let
                evens $ .filter xs $ fn (x) (> x 0)
              fn ()
                .fold evens 0 $ fn (acc x) (+ acc x)
"#;

    let mut lowered = compile_and_lower_snapshot(
      snapshot,
      "demo.letfuse",
      &[
        "counter",
        "let-pipeline",
        "let-pipeline-direct-fold",
        "multi-use-not-fused",
        "effect-barrier-not-crossed",
        "closure-capture-not-inlined",
      ],
    );
    let stats = optimize_typed_program(&mut lowered);
    assert!(stats.fused_pipelines >= 4, "expected >= 4 fusions, got {stats:?}");

    // Single-use let-bound `filter -> map -> .fold` fuses to a single `NativeListFoldl`.
    assert_eq!(count_list_hofs_in_def(&lowered, "demo.letfuse", "let-pipeline"), (0, 0, 1));
    assert!(
      matches!(
        fn_body(&lowered, "demo.letfuse", "let-pipeline")[0].kind,
        TypedExprKind::CallProc {
          proc: CalcitProc::NativeListFoldl,
          ..
        }
      ),
      "expected single NativeListFoldl for let-pipeline, got {:?}",
      fn_body(&lowered, "demo.letfuse", "let-pipeline")[0].kind
    );

    // Single-use let-bound `filter -> map -> fold` with intervening pure let and outer let binding.
    assert_eq!(
      count_list_hofs_in_def(&lowered, "demo.letfuse", "let-pipeline-direct-fold"),
      (0, 0, 1)
    );

    // Multi-use let binding must NOT be duplicated/fused.
    assert_eq!(
      count_list_hofs_in_def(&lowered, "demo.letfuse", "multi-use-not-fused"),
      (0, 1, 2),
      "multi-use `evens` must remain a separate filter"
    );

    // Intervening side-effectful `reset!` blocks crossing fusion.
    assert_eq!(
      count_list_hofs_in_def(&lowered, "demo.letfuse", "effect-barrier-not-crossed"),
      (0, 1, 1),
      "must not move filter across reset! side effect"
    );

    // Closure-captured let binding must NOT be inlined into the closure body.
    assert_eq!(
      count_list_hofs_in_def(&lowered, "demo.letfuse", "closure-capture-not-inlined"),
      (0, 1, 1),
      "must not inline let-bound filter into closure that may run multiple times"
    );

    let (_report, errors) = crate::typed_ir_lint::lint_typed_program(&lowered);
    assert!(errors.is_empty(), "post-fusion CoreLint failed: {errors:?}");
  }

  #[test]
  fn folds_safe_rem_and_never_folds_nan_inf_or_rem_traps() {
    let safe_rem = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeNumberRem,
        args: vec![num_lit(-10.0), num_lit(3.0)],
      },
    );
    let rem_by_zero = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeNumberRem,
        args: vec![num_lit(10.0), num_lit(0.0)],
      },
    );
    let rem_non_int = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeNumberRem,
        args: vec![num_lit(5.5), num_lit(2.0)],
      },
    );
    let rem_unsafe_int = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeNumberRem,
        args: vec![num_lit(1e20), num_lit(3.0)],
      },
    );
    let nan_add = TypedExpr::new(
      num_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeAdd,
        args: vec![num_lit(f64::NAN), num_lit(1.0)],
      },
    );
    let nan_eq = TypedExpr::new(
      bool_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeEquals,
        args: vec![num_lit(f64::NAN), num_lit(f64::NAN)],
      },
    );
    let inf_lt = TypedExpr::new(
      bool_ty(),
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeLessThan,
        args: vec![num_lit(f64::INFINITY), num_lit(1.0)],
      },
    );

    let mut program = single_module_program(
      "demo.remtrap",
      vec![
        make_fn_def(
          "demo.remtrap",
          "safe-rem",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![safe_rem],
        ),
        make_fn_def(
          "demo.remtrap",
          "rem-zero",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![rem_by_zero],
        ),
        make_fn_def(
          "demo.remtrap",
          "rem-frac",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![rem_non_int],
        ),
        make_fn_def(
          "demo.remtrap",
          "rem-big",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![rem_unsafe_int],
        ),
        make_fn_def(
          "demo.remtrap",
          "nan-add",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![nan_add],
        ),
        make_fn_def(
          "demo.remtrap",
          "nan-eq",
          vec![],
          bool_ty(),
          TypedEffects::default(),
          &[],
          vec![nan_eq],
        ),
        make_fn_def(
          "demo.remtrap",
          "inf-lt",
          vec![],
          bool_ty(),
          TypedEffects::default(),
          &[],
          vec![inf_lt],
        ),
      ],
    );

    let stats = optimize_typed_program(&mut program);
    assert_eq!(stats.folded_constants, 1);

    assert!(matches!(
      fn_body(&program, "demo.remtrap", "safe-rem")[0].kind,
      TypedExprKind::Literal(TypedLiteral::Number(n)) if (n - (-1.0)).abs() < f64::EPSILON
    ));
    for name in ["rem-zero", "rem-frac", "rem-big", "nan-add", "nan-eq", "inf-lt"] {
      assert!(
        matches!(fn_body(&program, "demo.remtrap", name)[0].kind, TypedExprKind::CallProc { .. }),
        "trap/non-finite op in `{name}` must NOT be folded"
      );
    }

    verify_typed_program(&program).expect("post-opt CoreLint must pass");
  }

  #[test]
  fn propagates_let_literals_into_branches_and_respects_shadowing() {
    // let ((flag true)) (let ((base 10)) (if flag (+ base 32) (raise "dead"))) => 42.0
    let propagate_and_fold = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("flag"),
          idx: 0,
          ty: bool_ty(),
        },
        init: Box::new(bool_lit(true)),
        body: vec![TypedExpr::new(
          num_ty(),
          TypedExprKind::Let {
            binding: TypedParam {
              sym: Arc::from("base"),
              idx: 1,
              ty: num_ty(),
            },
            init: Box::new(num_lit(10.0)),
            body: vec![TypedExpr::new(
              num_ty(),
              TypedExprKind::If {
                cond: Box::new(TypedExpr::new(
                  bool_ty(),
                  TypedExprKind::Local {
                    sym: Arc::from("flag"),
                    idx: 0,
                  },
                )),
                then_branch: Box::new(TypedExpr::new(
                  num_ty(),
                  TypedExprKind::CallProc {
                    proc: CalcitProc::NativeAdd,
                    args: vec![
                      TypedExpr::new(
                        num_ty(),
                        TypedExprKind::Local {
                          sym: Arc::from("base"),
                          idx: 1,
                        },
                      ),
                      num_lit(32.0),
                    ],
                  },
                )),
                else_branch: Box::new(TypedExpr::new(
                  never_ty(),
                  TypedExprKind::CallProc {
                    proc: CalcitProc::Raise,
                    args: vec![str_lit("dead")],
                  },
                )),
              },
            )],
          },
        )],
      },
    );

    // Shadowing: let ((x 10)) (+ x (let ((x 20)) x)) => 30.0
    let shadowed_sum = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("x"),
          idx: 0,
          ty: num_ty(),
        },
        init: Box::new(num_lit(10.0)),
        body: vec![TypedExpr::new(
          num_ty(),
          TypedExprKind::CallProc {
            proc: CalcitProc::NativeAdd,
            args: vec![
              TypedExpr::new(
                num_ty(),
                TypedExprKind::Local {
                  sym: Arc::from("x"),
                  idx: 0,
                },
              ),
              TypedExpr::new(
                num_ty(),
                TypedExprKind::Let {
                  binding: TypedParam {
                    sym: Arc::from("x"),
                    idx: 0,
                    ty: num_ty(),
                  },
                  init: Box::new(num_lit(20.0)),
                  body: vec![TypedExpr::new(
                    num_ty(),
                    TypedExprKind::Local {
                      sym: Arc::from("x"),
                      idx: 0,
                    },
                  )],
                },
              ),
            ],
          },
        )],
      },
    );

    let mut program = single_module_program(
      "demo.constprop",
      vec![
        make_fn_def(
          "demo.constprop",
          "branch-fold",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![propagate_and_fold],
        ),
        make_fn_def(
          "demo.constprop",
          "shadow-sum",
          vec![],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![shadowed_sum],
        ),
      ],
    );

    let stats = optimize_typed_program(&mut program);
    assert!(stats.propagated_constants >= 4, "expected constant propagations, got {stats:?}");
    assert_eq!(stats.eliminated_branches, 1);
    assert_eq!(stats.folded_constants, 2);
    assert_eq!(stats.eliminated_pure_lets, 4);

    assert!(matches!(
      fn_body(&program, "demo.constprop", "branch-fold")[0].kind,
      TypedExprKind::Literal(TypedLiteral::Number(n)) if (n - 42.0).abs() < f64::EPSILON
    ));
    assert!(matches!(
      fn_body(&program, "demo.constprop", "shadow-sum")[0].kind,
      TypedExprKind::Literal(TypedLiteral::Number(n)) if (n - 30.0).abs() < f64::EPSILON
    ));

    verify_typed_program(&program).expect("post-opt CoreLint must pass");
  }

  #[test]
  fn copy_propagates_trivial_local_lets_while_respecting_shadowing_and_reset_ref() {
    // 1. Copy propagation: fn (a) (let ((b a)) (+ b 1)) => (+ a 1)
    let trivial_copy = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("b"),
          idx: 1,
          ty: num_ty(),
        },
        init: Box::new(TypedExpr::new(
          num_ty(),
          TypedExprKind::Local {
            sym: Arc::from("a"),
            idx: 0,
          },
        )),
        body: vec![TypedExpr::new(
          num_ty(),
          TypedExprKind::CallProc {
            proc: CalcitProc::NativeAdd,
            args: vec![
              TypedExpr::new(
                num_ty(),
                TypedExprKind::Local {
                  sym: Arc::from("b"),
                  idx: 1,
                },
              ),
              num_lit(1.0),
            ],
          },
        )],
      },
    );

    // 2. Shadowing guard: fn (a) (let ((b a)) (let ((a 99)) (+ b a)))
    // Inner `a` shadows outer `a`, so `b` must NOT be replaced by `a` inside inner `let`!
    let copy_shadowed = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("b"),
          idx: 1,
          ty: num_ty(),
        },
        init: Box::new(TypedExpr::new(
          num_ty(),
          TypedExprKind::Local {
            sym: Arc::from("a"),
            idx: 0,
          },
        )),
        body: vec![TypedExpr::new(
          num_ty(),
          TypedExprKind::Let {
            binding: TypedParam {
              sym: Arc::from("a"),
              idx: 2,
              ty: num_ty(),
            },
            init: Box::new(num_lit(99.0)),
            body: vec![TypedExpr::new(
              num_ty(),
              TypedExprKind::CallProc {
                proc: CalcitProc::NativeAdd,
                args: vec![
                  TypedExpr::new(
                    num_ty(),
                    TypedExprKind::Local {
                      sym: Arc::from("b"),
                      idx: 1,
                    },
                  ),
                  TypedExpr::new(
                    num_ty(),
                    TypedExprKind::Local {
                      sym: Arc::from("a"),
                      idx: 2,
                    },
                  ),
                ],
              },
            )],
          },
        )],
      },
    );

    // 3. ResetRef guard: fn (r: Ref<Number>) (let ((alias r)) (reset! alias 7))
    let ref_ty = Arc::new(CalcitTypeAnnotation::Ref(num_ty(), Default::default()));
    let copy_reset_ref = TypedExpr::new(
      num_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("alias"),
          idx: 1,
          ty: ref_ty.clone(),
        },
        init: Box::new(TypedExpr::new(
          ref_ty.clone(),
          TypedExprKind::Local {
            sym: Arc::from("r"),
            idx: 0,
          },
        )),
        body: vec![TypedExpr::new(
          num_ty(),
          TypedExprKind::ResetRef {
            target: Box::new(TypedExpr::new(
              ref_ty.clone(),
              TypedExprKind::Local {
                sym: Arc::from("alias"),
                idx: 1,
              },
            )),
            value: Box::new(num_lit(7.0)),
          },
        )],
      },
    );

    // 4. Identity let with impure init: let ((x (println "hi"))) x => (println "hi")
    let identity_impure_let = TypedExpr::new(
      unit_ty(),
      TypedExprKind::Let {
        binding: TypedParam {
          sym: Arc::from("x"),
          idx: 0,
          ty: unit_ty(),
        },
        init: Box::new(TypedExpr::new(
          unit_ty(),
          TypedExprKind::CallDirect {
            callee_ns: Arc::from(crate::calcit::CORE_NS),
            callee_def: Arc::from("println"),
            args: vec![str_lit("hi")],
          },
        )),
        body: vec![TypedExpr::new(
          unit_ty(),
          TypedExprKind::Local {
            sym: Arc::from("x"),
            idx: 0,
          },
        )],
      },
    );

    let mut program = single_module_program(
      "demo.copyprop",
      vec![
        make_fn_def(
          "demo.copyprop",
          "trivial-copy",
          vec![TypedParam {
            sym: Arc::from("a"),
            idx: 0,
            ty: num_ty(),
          }],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![trivial_copy],
        ),
        make_fn_def(
          "demo.copyprop",
          "copy-shadowed",
          vec![TypedParam {
            sym: Arc::from("a"),
            idx: 0,
            ty: num_ty(),
          }],
          num_ty(),
          TypedEffects::default(),
          &[],
          vec![copy_shadowed],
        ),
        make_fn_def(
          "demo.copyprop",
          "copy-reset-ref",
          vec![TypedParam {
            sym: Arc::from("r"),
            idx: 0,
            ty: ref_ty,
          }],
          num_ty(),
          TypedEffects {
            state: true,
            ..Default::default()
          },
          &["state"],
          vec![copy_reset_ref],
        ),
        make_fn_def(
          "demo.copyprop",
          "identity-impure",
          vec![],
          unit_ty(),
          TypedEffects {
            io: true,
            ..Default::default()
          },
          &["io"],
          vec![identity_impure_let],
        ),
      ],
    );

    let _stats = optimize_typed_program(&mut program);

    // `trivial-copy` becomes `(+ a 1)` directly.
    assert!(matches!(
      &fn_body(&program, "demo.copyprop", "trivial-copy")[0].kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeAdd,
        args,
      } if matches!(&args[0].kind, TypedExprKind::Local { sym, idx: 0 } if sym.as_ref() == "a")
    ));

    // `copy-shadowed` must keep `let ((b a)) (+ b 99)` and NEVER capture inner `a`.
    assert!(matches!(
      &fn_body(&program, "demo.copyprop", "copy-shadowed")[0].kind,
      TypedExprKind::Let { binding, body, .. }
        if binding.sym.as_ref() == "b"
          && matches!(
            &body[0].kind,
            TypedExprKind::CallProc { proc: CalcitProc::NativeAdd, args }
              if matches!(&args[0].kind, TypedExprKind::Local { sym, idx: 1 } if sym.as_ref() == "b")
                && matches!(args[1].kind, TypedExprKind::Literal(TypedLiteral::Number(n)) if (n - 99.0).abs() < f64::EPSILON)
          )
    ));

    // `copy-reset-ref` must keep `let ((alias r)) (reset! alias 7)`.
    assert!(matches!(
      fn_body(&program, "demo.copyprop", "copy-reset-ref")[0].kind,
      TypedExprKind::Let { .. }
    ));

    // `identity-impure` collapses to `(println "hi")`.
    assert!(matches!(
      &fn_body(&program, "demo.copyprop", "identity-impure")[0].kind,
      TypedExprKind::CallDirect { callee_def, .. } if callee_def.as_ref() == "println"
    ));

    verify_typed_program(&program).expect("post-opt CoreLint must pass");
  }

  #[test]
  fn inlines_small_pure_helpers_preserving_ltr_side_effects_and_defs() {
    // Helper 1: `square(x) = (* x x)` (uses `x` twice, 3 AST nodes).
    let square = make_fn_def(
      "demo.inline",
      "square",
      vec![TypedParam {
        sym: Arc::from("x"),
        idx: 0,
        ty: num_ty(),
      }],
      num_ty(),
      TypedEffects::default(),
      &[],
      vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::CallProc {
          proc: CalcitProc::NativeMultiply,
          args: vec![
            TypedExpr::new(
              num_ty(),
              TypedExprKind::Local {
                sym: Arc::from("x"),
                idx: 0,
              },
            ),
            TypedExpr::new(
              num_ty(),
              TypedExprKind::Local {
                sym: Arc::from("x"),
                idx: 0,
              },
            ),
          ],
        },
      )],
    );

    // Helper 2: `sub-rev(a, b) = (- b a)` (each param used once, reverses param order in body!).
    let sub_rev = make_fn_def(
      "demo.inline",
      "sub-rev",
      vec![
        TypedParam {
          sym: Arc::from("a"),
          idx: 0,
          ty: num_ty(),
        },
        TypedParam {
          sym: Arc::from("b"),
          idx: 1,
          ty: num_ty(),
        },
      ],
      num_ty(),
      TypedEffects::default(),
      &[],
      vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::CallProc {
          proc: CalcitProc::NativeMinus,
          args: vec![
            TypedExpr::new(
              num_ty(),
              TypedExprKind::Local {
                sym: Arc::from("b"),
                idx: 1,
              },
            ),
            TypedExpr::new(
              num_ty(),
              TypedExprKind::Local {
                sym: Arc::from("a"),
                idx: 0,
              },
            ),
          ],
        },
      )],
    );

    // Helper 3: `impure-tick()` (:io effect, returns Number).
    let impure_tick = make_fn_def(
      "demo.inline",
      "impure-tick",
      vec![TypedParam {
        sym: Arc::from("tag"),
        idx: 0,
        ty: str_ty(),
      }],
      num_ty(),
      TypedEffects {
        io: true,
        ..Default::default()
      },
      &["io"],
      vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::Let {
          binding: TypedParam {
            sym: Arc::from("_io"),
            idx: 1,
            ty: unit_ty(),
          },
          init: Box::new(TypedExpr::new(
            unit_ty(),
            TypedExprKind::CallDirect {
              callee_ns: Arc::from(crate::calcit::CORE_NS),
              callee_def: Arc::from("println"),
              args: vec![TypedExpr::new(
                str_ty(),
                TypedExprKind::Local {
                  sym: Arc::from("tag"),
                  idx: 0,
                },
              )],
            },
          )),
          body: vec![num_lit(1.0)],
        },
      )],
    );

    // Helper 4: recursive `countdown(n)` (must NOT be inlined).
    let countdown = make_fn_def(
      "demo.inline",
      "countdown",
      vec![TypedParam {
        sym: Arc::from("n"),
        idx: 0,
        ty: num_ty(),
      }],
      num_ty(),
      TypedEffects::default(),
      &[],
      vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::If {
          cond: Box::new(TypedExpr::new(
            bool_ty(),
            TypedExprKind::CallProc {
              proc: CalcitProc::NativeLessThan,
              args: vec![
                TypedExpr::new(
                  num_ty(),
                  TypedExprKind::Local {
                    sym: Arc::from("n"),
                    idx: 0,
                  },
                ),
                num_lit(1.0),
              ],
            },
          )),
          then_branch: Box::new(num_lit(0.0)),
          else_branch: Box::new(TypedExpr::new(
            num_ty(),
            TypedExprKind::CallDirect {
              callee_ns: Arc::from("demo.inline"),
              callee_def: Arc::from("countdown"),
              args: vec![TypedExpr::new(
                num_ty(),
                TypedExprKind::CallProc {
                  proc: CalcitProc::NativeMinus,
                  args: vec![
                    TypedExpr::new(
                      num_ty(),
                      TypedExprKind::Local {
                        sym: Arc::from("n"),
                        idx: 0,
                      },
                    ),
                    num_lit(1.0),
                  ],
                },
              )],
            },
          )),
        },
      )],
    );

    // Caller A: `square(5)` -> inlines and folds all the way to `25.0`.
    let call_const_square = make_fn_def(
      "demo.inline",
      "call-const-square",
      vec![],
      num_ty(),
      TypedEffects::default(),
      &[],
      vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::CallDirect {
          callee_ns: Arc::from("demo.inline"),
          callee_def: Arc::from("square"),
          args: vec![num_lit(5.0)],
        },
      )],
    );

    // Caller B: `square((+ y 1))` -> pure compound arg is Let-bound ONCE before `(* x' x')`.
    let call_compound_square = make_fn_def(
      "demo.inline",
      "call-compound-square",
      vec![TypedParam {
        sym: Arc::from("y"),
        idx: 0,
        ty: num_ty(),
      }],
      num_ty(),
      TypedEffects::default(),
      &[],
      vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::CallDirect {
          callee_ns: Arc::from("demo.inline"),
          callee_def: Arc::from("square"),
          args: vec![TypedExpr::new(
            num_ty(),
            TypedExprKind::CallProc {
              proc: CalcitProc::NativeAdd,
              args: vec![
                TypedExpr::new(
                  num_ty(),
                  TypedExprKind::Local {
                    sym: Arc::from("y"),
                    idx: 0,
                  },
                ),
                num_lit(1.0),
              ],
            },
          )],
        },
      )],
    );

    // Caller C: `sub-rev((impure-tick "first"), (impure-tick "second"))`
    // Must inline with LTR `Let` bindings so "first" runs strictly before "second"!
    let call_ltr_impure = make_fn_def(
      "demo.inline",
      "call-ltr-impure",
      vec![],
      num_ty(),
      TypedEffects {
        io: true,
        ..Default::default()
      },
      &["io"],
      vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::CallDirect {
          callee_ns: Arc::from("demo.inline"),
          callee_def: Arc::from("sub-rev"),
          args: vec![
            TypedExpr::new(
              num_ty(),
              TypedExprKind::CallDirect {
                callee_ns: Arc::from("demo.inline"),
                callee_def: Arc::from("impure-tick"),
                args: vec![str_lit("first")],
              },
            ),
            TypedExpr::new(
              num_ty(),
              TypedExprKind::CallDirect {
                callee_ns: Arc::from("demo.inline"),
                callee_def: Arc::from("impure-tick"),
                args: vec![str_lit("second")],
              },
            ),
          ],
        },
      )],
    );

    // Caller D: `square((impure-tick "once"))` -> NOT inlined (impure arg + param used twice).
    let call_impure_multiuse = make_fn_def(
      "demo.inline",
      "call-impure-multiuse",
      vec![],
      num_ty(),
      TypedEffects {
        io: true,
        ..Default::default()
      },
      &["io"],
      vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::CallDirect {
          callee_ns: Arc::from("demo.inline"),
          callee_def: Arc::from("square"),
          args: vec![TypedExpr::new(
            num_ty(),
            TypedExprKind::CallDirect {
              callee_ns: Arc::from("demo.inline"),
              callee_def: Arc::from("impure-tick"),
              args: vec![str_lit("once")],
            },
          )],
        },
      )],
    );

    // Caller E: `countdown(3)` -> NOT inlined (recursive helper).
    let call_recursive = make_fn_def(
      "demo.inline",
      "call-recursive",
      vec![],
      num_ty(),
      TypedEffects::default(),
      &[],
      vec![TypedExpr::new(
        num_ty(),
        TypedExprKind::CallDirect {
          callee_ns: Arc::from("demo.inline"),
          callee_def: Arc::from("countdown"),
          args: vec![num_lit(3.0)],
        },
      )],
    );

    let mut program = single_module_program(
      "demo.inline",
      vec![
        square,
        sub_rev,
        impure_tick,
        countdown,
        call_const_square,
        call_compound_square,
        call_ltr_impure,
        call_impure_multiuse,
        call_recursive,
      ],
    );

    let stats = optimize_typed_program(&mut program);
    assert_eq!(stats.inlined_calls, 3, "expected exactly 3 inlined calls, got {stats:?}");

    // Helper definitions must remain preserved in the module.
    assert!(program.modules["demo.inline"].defs.contains_key("square"));
    assert!(program.modules["demo.inline"].defs.contains_key("sub-rev"));

    // Caller A: `square(5)` folded completely to `25.0`.
    assert!(matches!(
      fn_body(&program, "demo.inline", "call-const-square")[0].kind,
      TypedExprKind::Literal(TypedLiteral::Number(n)) if (n - 25.0).abs() < f64::EPSILON
    ));

    // Caller B: `square((+ y 1))` evaluates `(+ y 1)` ONCE in a `Let`, then multiplies.
    assert!(matches!(
      &fn_body(&program, "demo.inline", "call-compound-square")[0].kind,
      TypedExprKind::Let { init, body, .. }
        if matches!(init.kind, TypedExprKind::CallProc { proc: CalcitProc::NativeAdd, .. })
          && matches!(body[0].kind, TypedExprKind::CallProc { proc: CalcitProc::NativeMultiply, .. })
    ));

    // Caller C: outer `Let` evaluates `(impure-tick "first")`, inner `Let` evaluates `(impure-tick "second")`.
    let TypedExprKind::Let {
      init: first_init,
      body: outer_body,
      ..
    } = &fn_body(&program, "demo.inline", "call-ltr-impure")[0].kind
    else {
      panic!("expected outer Let for LTR evaluation order");
    };
    assert!(matches!(
      &first_init.kind,
      TypedExprKind::CallDirect { callee_def, args, .. }
        if callee_def.as_ref() == "impure-tick"
          && matches!(&args[0].kind, TypedExprKind::Literal(TypedLiteral::Str(s)) if s.as_ref() == "first")
    ));
    let TypedExprKind::Let {
      init: second_init,
      body: inner_body,
      ..
    } = &outer_body[0].kind
    else {
      panic!("expected inner Let for LTR evaluation order");
    };
    assert!(matches!(
      &second_init.kind,
      TypedExprKind::CallDirect { callee_def, args, .. }
        if callee_def.as_ref() == "impure-tick"
          && matches!(&args[0].kind, TypedExprKind::Literal(TypedLiteral::Str(s)) if s.as_ref() == "second")
    ));
    assert!(matches!(
      inner_body[0].kind,
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeMinus,
        ..
      }
    ));

    // Caller D & E must remain `CallDirect`.
    assert!(matches!(
      &fn_body(&program, "demo.inline", "call-impure-multiuse")[0].kind,
      TypedExprKind::CallDirect { callee_def, .. } if callee_def.as_ref() == "square"
    ));
    assert!(matches!(
      &fn_body(&program, "demo.inline", "call-recursive")[0].kind,
      TypedExprKind::CallDirect { callee_def, .. } if callee_def.as_ref() == "countdown"
    ));

    verify_typed_program(&program).expect("post-opt CoreLint must pass");
  }
}
