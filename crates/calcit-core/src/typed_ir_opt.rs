//! `:features`-driven optimization pass for [`TypedProgram`].
//!
//! Operates directly on lowered [`TypedProgram`] IR while preserving every
//! [`crate::typed_ir_lint`] type, scope, exhaustiveness, and `Never` invariant:
//!
//! 1. **Pure constant folding**: folds pure scalar arithmetic, comparison,
//!    boolean, and string operations when all operands are compile-time
//!    literals (never folding division by zero, non-finite results, or values
//!    violating a refined numeric type).
//! 2. **Dead-branch elimination**: simplifies `If` expressions whose condition
//!    is a statically-known boolean literal to the live branch without altering
//!    `Never` or branch typing.
//! 3. **Pure unused `let` binding DCE**: drops unused `let` bindings strictly
//!    when the initializer is provably pure and total (no `:state`, `:io`,
//!    `:js-ffi`, host FFI, `ResetRef`, `Recur`, `raise`, `quit!`, or
//!    potentially-throwing / non-terminating operations).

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
  pub eliminated_branches: usize,
  pub eliminated_pure_lets: usize,
}

impl TypedIrOptStats {
  pub fn merge(&mut self, other: Self) {
    self.folded_constants += other.folded_constants;
    self.eliminated_branches += other.eliminated_branches;
    self.eliminated_pure_lets += other.eliminated_pure_lets;
  }

  pub fn total_optimizations(self) -> usize {
    self.folded_constants + self.eliminated_branches + self.eliminated_pure_lets
  }
}

/// Run effect-aware constant folding, dead-branch elimination, and pure unused
/// `let` DCE across every definition in `program`.
pub fn optimize_typed_program(program: &mut TypedProgram) -> TypedIrOptStats {
  let pure_fns = compute_provably_pure_defs(program);
  let mut stats = TypedIrOptStats::default();

  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      match &mut def.kind {
        TypedDefKind::Function(func) => optimize_fn(func, &pure_fns, &mut stats),
        TypedDefKind::GlobalRef { init, .. } => optimize_expr(init, &pure_fns, &mut stats),
        TypedDefKind::ImplDef(impl_def) => {
          for (_, method_expr) in &mut impl_def.methods {
            optimize_expr(method_expr, &pure_fns, &mut stats);
          }
        }
        TypedDefKind::Const(expr) => optimize_expr(expr, &pure_fns, &mut stats),
        TypedDefKind::StructDef(_) | TypedDefKind::EnumDef(_) | TypedDefKind::TraitDef(_) => {}
      }
    }
  }

  stats
}

fn optimize_fn(func: &mut TypedFn, pure_fns: &HashSet<(Arc<str>, Arc<str>)>, stats: &mut TypedIrOptStats) {
  for expr in &mut func.body {
    optimize_expr(expr, pure_fns, stats);
  }
}

fn optimize_expr(expr: &mut TypedExpr, pure_fns: &HashSet<(Arc<str>, Arc<str>)>, stats: &mut TypedIrOptStats) {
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

    optimize_expr(&mut cond, pure_fns, stats);
    if let TypedExprKind::Literal(TypedLiteral::Bool(flag)) = &cond.kind {
      stats.eliminated_branches += 1;
      let mut live = if *flag { *then_branch } else { *else_branch };
      optimize_expr(&mut live, pure_fns, stats);
      *expr = live;
      return;
    }

    optimize_expr(&mut then_branch, pure_fns, stats);
    optimize_expr(&mut else_branch, pure_fns, stats);
    expr.kind = TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    };
    return;
  }

  // Handle `Let` bottom-up so inner optimizations can make outer bindings unused
  // or turn initializers into provably pure expressions.
  if matches!(expr.kind, TypedExprKind::Let { .. }) {
    let TypedExprKind::Let {
      binding,
      mut init,
      mut body,
    } = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit))
    else {
      unreachable!();
    };

    optimize_expr(&mut init, pure_fns, stats);
    for item in &mut body {
      optimize_expr(item, pure_fns, stats);
    }

    if !exprs_use_local(&body, &binding.sym, binding.idx) && is_pure_expr(&init, pure_fns) {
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
        optimize_expr(item, pure_fns, stats);
      }
    }
    TypedExprKind::CallDirect { args, .. } | TypedExprKind::CallProc { args, .. } => {
      for arg in args {
        optimize_expr(arg, pure_fns, stats);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      optimize_expr(callee, pure_fns, stats);
      for arg in args {
        optimize_expr(arg, pure_fns, stats);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      optimize_expr(receiver, pure_fns, stats);
      for arg in args {
        optimize_expr(arg, pure_fns, stats);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      optimize_expr(trait_ref, pure_fns, stats);
      optimize_expr(receiver, pure_fns, stats);
      for arg in args {
        optimize_expr(arg, pure_fns, stats);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, value) in fields {
        optimize_expr(value, pure_fns, stats);
      }
    }
    TypedExprKind::StructFieldGet { target, .. } => optimize_expr(target, pure_fns, stats),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      optimize_expr(target, pure_fns, stats);
      for update in updates {
        optimize_expr(&mut update.value, pure_fns, stats);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for payload in payloads {
        optimize_expr(payload, pure_fns, stats);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      optimize_expr(scrutinee, pure_fns, stats);
      for arm in arms {
        optimize_expr(&mut arm.body, pure_fns, stats);
      }
    }
    TypedExprKind::TupleNth { tuple, .. } => optimize_expr(tuple, pure_fns, stats),
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        optimize_expr(k, pure_fns, stats);
        optimize_expr(v, pure_fns, stats);
      }
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } => optimize_expr(value, pure_fns, stats),
    TypedExprKind::AnyDowncast { boxed, .. } => optimize_expr(boxed, pure_fns, stats),
    TypedExprKind::Lambda(func) => optimize_fn(func, pure_fns, stats),
    TypedExprKind::ResetRef { target, value } => {
      optimize_expr(target, pure_fns, stats);
      optimize_expr(value, pure_fns, stats);
    }
    TypedExprKind::JsHostBoundary(op) => optimize_js_host_op(op, pure_fns, stats),
  }

  // Attempt constant folding after operands are optimized.
  if let Some(folded) = try_fold_constant(expr) {
    stats.folded_constants += 1;
    expr.kind = TypedExprKind::Literal(folded);
  }
}

fn optimize_js_host_op(op: &mut TypedJsHostOp, pure_fns: &HashSet<(Arc<str>, Arc<str>)>, stats: &mut TypedIrOptStats) {
  match op {
    TypedJsHostOp::Global { .. } | TypedJsHostOp::ModuleImport { .. } | TypedJsHostOp::RawCode(_) => {}
    TypedJsHostOp::GlobalCall { args, .. } | TypedJsHostOp::ArrayLiteral(args) => {
      for arg in args {
        optimize_expr(arg, pure_fns, stats);
      }
    }
    TypedJsHostOp::Typeof(inner)
    | TypedJsHostOp::JsStrCheck(inner)
    | TypedJsHostOp::UnsafeCoerce(inner)
    | TypedJsHostOp::JsStringNew(inner)
    | TypedJsHostOp::JsStrToUpperCase { value: inner, .. }
    | TypedJsHostOp::JsStrToLowerCase { value: inner, .. }
    | TypedJsHostOp::JsCallableCheck(inner)
    | TypedJsHostOp::NullishCheck { value: inner, .. }
    | TypedJsHostOp::NullishToOption(inner)
    | TypedJsHostOp::Await(inner)
    | TypedJsHostOp::Exists(inner)
    | TypedJsHostOp::JsCast { value: inner, .. }
    | TypedJsHostOp::TryJsCast { value: inner, .. }
    | TypedJsHostOp::JsCastFn { value: inner, .. }
    | TypedJsHostOp::TryJs { body: inner, .. }
    | TypedJsHostOp::ToCirruEdn(inner)
    | TypedJsHostOp::PropGet { target: inner, .. } => optimize_expr(inner, pure_fns, stats),
    TypedJsHostOp::New { ctor, args } => {
      optimize_expr(ctor, pure_fns, stats);
      for arg in args {
        optimize_expr(arg, pure_fns, stats);
      }
    }
    TypedJsHostOp::ObjectLiteral(pairs) => {
      for (k, v) in pairs {
        optimize_expr(k, pure_fns, stats);
        optimize_expr(v, pure_fns, stats);
      }
    }
    TypedJsHostOp::IndexGet { target, key, .. } | TypedJsHostOp::Delete { target, key } => {
      optimize_expr(target, pure_fns, stats);
      optimize_expr(key, pure_fns, stats);
    }
    TypedJsHostOp::PropSet { target, value, .. } => {
      optimize_expr(target, pure_fns, stats);
      optimize_expr(value, pure_fns, stats);
    }
    TypedJsHostOp::SetVar { value, .. } => {
      // Do not rewrite `target` lvalue; optimize the RHS value only.
      optimize_expr(value, pure_fns, stats);
    }
    TypedJsHostOp::ForAwait { iterable, callback } => {
      optimize_expr(iterable, pure_fns, stats);
      optimize_expr(callback, pure_fns, stats);
    }
    TypedJsHostOp::TimeoutCall { ms, callback } => {
      optimize_expr(ms, pure_fns, stats);
      optimize_expr(callback, pure_fns, stats);
    }
    TypedJsHostOp::ToJsData { value, options } | TypedJsHostOp::ExtractCirruEdn { value, options } => {
      optimize_expr(value, pure_fns, stats);
      if let Some(opt) = options {
        optimize_expr(opt, pure_fns, stats);
      }
    }
    TypedJsHostOp::ToCalcitData { value, no_keyword } => {
      optimize_expr(value, pure_fns, stats);
      if let Some(nk) = no_keyword {
        optimize_expr(nk, pure_fns, stats);
      }
    }
    TypedJsHostOp::IndexSet { target, key, value } => {
      optimize_expr(target, pure_fns, stats);
      optimize_expr(key, pure_fns, stats);
      optimize_expr(value, pure_fns, stats);
    }
    TypedJsHostOp::MethodCall { receiver, args, .. } => {
      optimize_expr(receiver, pure_fns, stats);
      for arg in args {
        optimize_expr(arg, pure_fns, stats);
      }
    }
    TypedJsHostOp::JsStrReplace {
      value,
      pattern,
      replacement,
      ..
    } => {
      optimize_expr(value, pure_fns, stats);
      optimize_expr(pattern, pure_fns, stats);
      optimize_expr(replacement, pure_fns, stats);
    }
    TypedJsHostOp::JsStrReplaceRegex {
      value, regex, callback, ..
    } => {
      optimize_expr(value, pure_fns, stats);
      optimize_expr(regex, pure_fns, stats);
      optimize_expr(callback, pure_fns, stats);
    }
    TypedJsHostOp::JsStrCharCodeAt { value, index, .. } => {
      optimize_expr(value, pure_fns, stats);
      optimize_expr(index, pure_fns, stats);
    }
    TypedJsHostOp::InstanceOf { ctor, value } => {
      optimize_expr(ctor, pure_fns, stats);
      optimize_expr(value, pure_fns, stats);
    }
  }
}

// ---------------------------------------------------------------------------
// Constant folding
// ---------------------------------------------------------------------------

fn literal_fits_expr_ty(lit: &TypedLiteral, expr_ty: &CalcitTypeAnnotation) -> bool {
  if let TypedLiteral::Number(n) = lit {
    if !n.is_finite() {
      return false;
    }
    if let CalcitTypeAnnotation::Numeric(refinement) = expr_ty {
      return refinement.accepts(*n);
    }
  }
  true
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
    "not" => match args {
      [a] => Some(TypedLiteral::Bool(!as_bool(a)?)),
      _ => None,
    },
    "str" => {
      let mut out = String::new();
      for arg in args {
        out.push_str(as_str(arg)?);
      }
      Some(TypedLiteral::Str(Arc::from(out)))
    }
    "starts-with?" => match args {
      [s, prefix] => Some(TypedLiteral::Bool(as_str(s)?.starts_with(as_str(prefix)?))),
      _ => None,
    },
    "ends-with?" => match args {
      [s, suffix] => Some(TypedLiteral::Bool(as_str(s)?.ends_with(as_str(suffix)?))),
      _ => None,
    },
    "blank?" => match args {
      [s] => Some(TypedLiteral::Bool(as_str(s)?.trim().is_empty())),
      _ => None,
    },
    "replace" | "str-replace" => match args {
      [s, from, to] => Some(TypedLiteral::Str(Arc::from(as_str(s)?.replace(as_str(from)?, as_str(to)?)))),
      _ => None,
    },
    "floor" => match args {
      [a] => {
        let res = as_finite_number(a)?.floor();
        res.is_finite().then_some(TypedLiteral::Number(res))
      }
      _ => None,
    },
    "ceil" => match args {
      [a] => {
        let res = as_finite_number(a)?.ceil();
        res.is_finite().then_some(TypedLiteral::Number(res))
      }
      _ => None,
    },
    "integer?" => match args {
      [a] => Some(TypedLiteral::Bool(as_finite_number(a)?.fract() == 0.0)),
      _ => None,
    },
    "nil?" => match args {
      [a] => match &a.kind {
        TypedExprKind::Literal(TypedLiteral::Nil) => Some(TypedLiteral::Bool(true)),
        TypedExprKind::Literal(_) => Some(TypedLiteral::Bool(false)),
        _ => None,
      },
      _ => None,
    },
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
      _ => false,
    }
  });

  visiting.remove(key);
  memo.insert(key.clone(), is_pure);
  is_pure
}

fn is_pure_expr_with_program(
  expr: &TypedExpr,
  program: &TypedProgram,
  memo: &mut HashMap<(Arc<str>, Arc<str>), bool>,
  visiting: &mut HashSet<(Arc<str>, Arc<str>)>,
) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Lambda(_) => true,
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. }
    | TypedExprKind::Do(elements)
    | TypedExprKind::EnumConstruct { payloads: elements, .. } => {
      elements.iter().all(|e| is_pure_expr_with_program(e, program, memo, visiting))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .all(|(k, v)| is_pure_expr_with_program(k, program, memo, visiting) && is_pure_expr_with_program(v, program, memo, visiting)),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().all(|(_, v)| is_pure_expr_with_program(v, program, memo, visiting)),
    TypedExprKind::StructFieldGet { target, .. } | TypedExprKind::TupleNth { tuple: target, .. } => {
      is_pure_expr_with_program(target, program, memo, visiting)
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      is_pure_expr_with_program(target, program, memo, visiting)
        && updates.iter().all(|u| is_pure_expr_with_program(&u.value, program, memo, visiting))
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } | TypedExprKind::AnyDowncast { boxed: value, .. } => {
      is_pure_expr_with_program(value, program, memo, visiting)
    }
    TypedExprKind::Let { init, body, .. } => {
      is_pure_expr_with_program(init, program, memo, visiting)
        && body.iter().all(|e| is_pure_expr_with_program(e, program, memo, visiting))
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      is_pure_expr_with_program(cond, program, memo, visiting)
        && is_pure_expr_with_program(then_branch, program, memo, visiting)
        && is_pure_expr_with_program(else_branch, program, memo, visiting)
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      is_pure_expr_with_program(scrutinee, program, memo, visiting)
        && arms.iter().all(|arm| is_pure_expr_with_program(&arm.body, program, memo, visiting))
    }
    TypedExprKind::CallProc { proc, args } => {
      is_pure_total_proc(*proc, args) && args.iter().all(|a| is_pure_expr_with_program(a, program, memo, visiting))
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      let args_pure = args.iter().all(|a| is_pure_expr_with_program(a, program, memo, visiting));
      if !args_pure {
        return false;
      }
      if callee_ns.as_ref() == CORE_NS && is_pure_total_core_call(callee_def.as_ref(), args) {
        return true;
      }
      let key = (callee_ns.clone(), callee_def.clone());
      check_def_purity(&key, program, memo, visiting)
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

/// Returns `true` only when `expr` is provably pure and total (safe to discard
/// if its result is unused).
pub fn is_pure_expr(expr: &TypedExpr, pure_fns: &HashSet<(Arc<str>, Arc<str>)>) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Lambda(_) => true,
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::SetLiteral { elements, .. }
    | TypedExprKind::Do(elements)
    | TypedExprKind::EnumConstruct { payloads: elements, .. } => elements.iter().all(|e| is_pure_expr(e, pure_fns)),
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().all(|(k, v)| is_pure_expr(k, pure_fns) && is_pure_expr(v, pure_fns)),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().all(|(_, v)| is_pure_expr(v, pure_fns)),
    TypedExprKind::StructFieldGet { target, .. } | TypedExprKind::TupleNth { tuple: target, .. } => is_pure_expr(target, pure_fns),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      is_pure_expr(target, pure_fns) && updates.iter().all(|u| is_pure_expr(&u.value, pure_fns))
    }
    TypedExprKind::DynBox { value, .. } | TypedExprKind::AnyBox { value, .. } | TypedExprKind::AnyDowncast { boxed: value, .. } => {
      is_pure_expr(value, pure_fns)
    }
    TypedExprKind::Let { init, body, .. } => is_pure_expr(init, pure_fns) && body.iter().all(|e| is_pure_expr(e, pure_fns)),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => is_pure_expr(cond, pure_fns) && is_pure_expr(then_branch, pure_fns) && is_pure_expr(else_branch, pure_fns),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      is_pure_expr(scrutinee, pure_fns) && arms.iter().all(|arm| is_pure_expr(&arm.body, pure_fns))
    }
    TypedExprKind::CallProc { proc, args } => is_pure_total_proc(*proc, args) && args.iter().all(|a| is_pure_expr(a, pure_fns)),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if !args.iter().all(|a| is_pure_expr(a, pure_fns)) {
        return false;
      }
      if callee_ns.as_ref() == CORE_NS && is_pure_total_core_call(callee_def.as_ref(), args) {
        return true;
      }
      pure_fns.contains(&(callee_ns.clone(), callee_def.clone()))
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

fn is_nonzero_finite_literal(expr: &TypedExpr) -> bool {
  as_finite_number(expr).is_some_and(|n| n != 0.0)
}

fn is_pure_total_proc(proc: CalcitProc, args: &[TypedExpr]) -> bool {
  use CalcitProc::*;
  match proc {
    NativeAdd
    | NativeMinus
    | NativeMultiply
    | Round
    | Floor
    | Ceil
    | Sin
    | Cos
    | NativeNumberFract
    | BitAnd
    | BitOr
    | BitXor
    | BitNot
    | BitShl
    | BitShr
    | NativeEquals
    | NativeLessThan
    | NativeGreaterThan
    | Not
    | Identical
    | NativeCompare
    | NilQuestion
    | BoolQuestion
    | NumberQuestion
    | StringQuestion
    | TagQuestion
    | SymbolQuestion
    | ListQuestion
    | NativeListQ
    | MapQuestion
    | SetQuestion
    | EnumQuestion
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
    _ => false,
  }
}

fn is_pure_total_core_call(def: &str, args: &[TypedExpr]) -> bool {
  match def {
    "+" | "-" | "*" | "=" | "not=" | "/=" | "<" | "<=" | "&<=" | ">" | ">=" | "&>=" | "not" | "str" | "str-spaced" | "starts-with?"
    | "ends-with?" | "blank?" | "replace" | "str-replace" | "strip-prefix" | "strip-suffix" | "str-find-index" | "to-string"
    | "count" | "empty?" | "nil?" | "non-nil?" | "number?" | "string?" | "bool?" | "tag?" | "list?" | "map?" | "set?" | "fn?"
    | "struct?" | "enum?" | "integer?" | "ref?" | "buffer?" | "type-of" | "hash" | "round" | "floor" | "ceil" | "compare" | "min"
    | "max" | "&min" | "&max" | "option:some?" | "option:none?" | "option:unwrap-or" | "option:or" | "result:ok?" | "result:err?"
    | "result:unwrap-or" | "result:ok" | "result:err" | "nil->option" | "fs:path" | "fs-path:to-string" | "contains-field?"
    | "contains-index?" | "concat" | "distinct" | "to-list" | "map-entries" | "select-keys" | "merge" | "include" | "exclude"
    | "union" | "difference" | "intersection" => true,
    "/" => match args {
      [x] => is_nonzero_finite_literal(x),
      [_, rest @ ..] if !rest.is_empty() => rest.iter().all(is_nonzero_finite_literal),
      _ => false,
    },
    _ => false,
  }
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
    assert_eq!(stats.eliminated_pure_lets, 3);

    assert!(matches!(
      fn_body(&program, "demo.dce", "cascade")[0].kind,
      TypedExprKind::Literal(TypedLiteral::Number(n)) if (n - 99.0).abs() < f64::EPSILON
    ));
    assert!(matches!(
      fn_body(&program, "demo.dce", "shadow")[0].kind,
      TypedExprKind::Let { ref init, .. } if matches!(init.kind, TypedExprKind::Literal(TypedLiteral::Number(n)) if (n - 2.0).abs() < f64::EPSILON)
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
            hint-fn $ Fn (-> Number)
            let
                unused $ + 10 20
              if (= (+ 2 3) 5)
                + 40 2
                - 0 1
        |main! $ %{} :CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            hint-fn $ Fn (-> Number) (:features :io :state)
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
}
