//! Pre-Perceus collection pipeline stream fusion for [`TypedProgram`].
//!
//! Fuses adjacent `List<T>` higher-order combinators (`map`, `filter`, `foldl`/`fold`)
//! with inline non-variadic, non-recursive `Lambda` callbacks bottom-up before Perceus
//! RC lowering and WASM codegen:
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
//! Applying these rules bottom-up to a fixpoint collapses multi-stage pipelines such as
//! `filter -> map -> foldl` into a single `foldl` loop with zero intermediate `List`
//! allocations.

use super::*;

// Disjoint from `inline.rs` (40_000..53_500), `core_intrinsics.rs` (54_000..55_900),
// `loop_sroa.rs` (56_000..57_xxx), `field_hoist.rs` (58_000..59_499),
// `monomorphize.rs` (59_500..59_600), and `variadic.rs` (60_000+).
const STREAM_FUSION_SYNTH_IDX_START: u16 = 36_000;
const STREAM_FUSION_SYNTH_IDX_LIMIT: u16 = 39_900;

type LocalKey = (u16, Arc<str>);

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

pub(super) fn fuse_collection_pipelines_in_program(program: &mut TypedProgram) {
  for module in program.modules.values_mut() {
    for def in module.defs.values_mut() {
      let mut synth_idx = STREAM_FUSION_SYNTH_IDX_START;
      match &mut def.kind {
        TypedDefKind::Function(tf) => {
          for e in &mut tf.body {
            fuse_pipelines_in_expr(e, &mut synth_idx);
          }
        }
        TypedDefKind::GlobalRef { init, .. } => {
          fuse_pipelines_in_expr(init, &mut synth_idx);
        }
        TypedDefKind::Const(init) => {
          fuse_pipelines_in_expr(init, &mut synth_idx);
        }
        TypedDefKind::ImplDef(impl_def) => {
          for (_, m_expr) in &mut impl_def.methods {
            fuse_pipelines_in_expr(m_expr, &mut synth_idx);
          }
        }
        _ => {}
      }
    }
  }
}

fn fuse_pipelines_in_expr(expr: &mut TypedExpr, synth_idx: &mut u16) {
  // Bottom-up: fuse children first.
  match &mut expr.kind {
    TypedExprKind::Let { init, body, .. } => {
      fuse_pipelines_in_expr(init, synth_idx);
      for e in body {
        fuse_pipelines_in_expr(e, synth_idx);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      fuse_pipelines_in_expr(cond, synth_idx);
      fuse_pipelines_in_expr(then_branch, synth_idx);
      fuse_pipelines_in_expr(else_branch, synth_idx);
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
        fuse_pipelines_in_expr(x, synth_idx);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      fuse_pipelines_in_expr(callee, synth_idx);
      for a in args {
        fuse_pipelines_in_expr(a, synth_idx);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      fuse_pipelines_in_expr(receiver, synth_idx);
      for a in args {
        fuse_pipelines_in_expr(a, synth_idx);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      fuse_pipelines_in_expr(trait_ref, synth_idx);
      fuse_pipelines_in_expr(receiver, synth_idx);
      for a in args {
        fuse_pipelines_in_expr(a, synth_idx);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        fuse_pipelines_in_expr(v, synth_idx);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      fuse_pipelines_in_expr(target, synth_idx);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      fuse_pipelines_in_expr(target, synth_idx);
      for u in updates {
        fuse_pipelines_in_expr(&mut u.value, synth_idx);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        fuse_pipelines_in_expr(k, synth_idx);
        fuse_pipelines_in_expr(v, synth_idx);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      fuse_pipelines_in_expr(scrutinee, synth_idx);
      for arm in arms {
        fuse_pipelines_in_expr(&mut arm.body, synth_idx);
      }
    }
    TypedExprKind::Lambda(func) => {
      for e in &mut func.body {
        fuse_pipelines_in_expr(e, synth_idx);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      fuse_pipelines_in_expr(target, synth_idx);
      fuse_pipelines_in_expr(value, synth_idx);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child_mut(&mut |c: &mut TypedExpr| {
        fuse_pipelines_in_expr(c, synth_idx);
      });
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }

  // Repeatedly fuse at the current node so multi-stage pipelines like
  // `foldl(map(filter(xs, p), f), init, g)` and single-use `let`-bound chains
  // collapse in one bottom-up pass.
  while try_fuse_once(expr, synth_idx) || try_fuse_let_bound_hof(expr, synth_idx) {}
}

fn ty_blocks_fusion(ty: &CalcitTypeAnnotation) -> bool {
  ty.contains_type_var() || matches!(ty, CalcitTypeAnnotation::TypeSlot(_)) || ty_has_poly_or_any_enum(ty)
}

fn extract_concrete_list_elem_type(ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
  match ty {
    CalcitTypeAnnotation::List(elem) => (!ty_blocks_fusion(elem.as_ref())).then(|| elem.clone()),
    CalcitTypeAnnotation::TypeRef(..) => unwrap_schema_alias(ty).and_then(|r| extract_concrete_list_elem_type(r.as_ref())),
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
  !func.is_async
    && func.rest_param.is_none()
    && func.params.len() == expected_arity
    && !func.body.is_empty()
    && !ty_blocks_fusion(func.return_ty.as_ref())
    && !func.params.iter().any(|p| ty_blocks_fusion(p.ty.as_ref()))
    && !func.body.iter().any(typed_expr_has_direct_recur)
}

/// Conservative purity check for `foldl`'s `init` expression so hoisting `init`
/// before an inner `map`/`filter` stage cannot reorder observable side effects or traps.
fn is_pure_expr(expr: &TypedExpr) -> bool {
  match &expr.kind {
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Lambda(_) => true,
    TypedExprKind::ListLiteral { elements, .. }
    | TypedExprKind::SetLiteral { elements, .. }
    | TypedExprKind::TupleLiteral { elements }
    | TypedExprKind::EnumConstruct { payloads: elements, .. }
    | TypedExprKind::Do(elements) => elements.iter().all(is_pure_expr),
    TypedExprKind::MapLiteral { entries, .. } => entries.iter().all(|(k, v)| is_pure_expr(k) && is_pure_expr(v)),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().all(|(_, v)| is_pure_expr(v)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. } => is_pure_expr(target),
    TypedExprKind::StructFieldUpdate { target, updates } => is_pure_expr(target) && updates.iter().all(|u| is_pure_expr(&u.value)),
    TypedExprKind::Let { init, body, .. } => is_pure_expr(init) && body.iter().all(is_pure_expr),
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => is_pure_expr(cond) && is_pure_expr(then_branch) && is_pure_expr(else_branch),
    TypedExprKind::Match { scrutinee, arms, .. } => is_pure_expr(scrutinee) && arms.iter().all(|a| is_pure_expr(&a.body)),
    TypedExprKind::CallProc { proc, args } => {
      matches!(
        proc,
        CalcitProc::List
          | CalcitProc::NativeMap
          | CalcitProc::Set
          | CalcitProc::NativeAdd
          | CalcitProc::NativeMinus
          | CalcitProc::NativeMultiply
          | CalcitProc::NativeEquals
          | CalcitProc::NativeLessThan
          | CalcitProc::NativeGreaterThan
          | CalcitProc::Not
          | CalcitProc::NativeStrConcat
      ) && args.iter().all(is_pure_expr)
    }
    TypedExprKind::CallDirect { .. }
    | TypedExprKind::CallDynamic { .. }
    | TypedExprKind::CallMethod { .. }
    | TypedExprKind::TraitCall { .. }
    | TypedExprKind::AnyDowncast { .. }
    | TypedExprKind::ResetRef { .. }
    | TypedExprKind::Recur(_)
    | TypedExprKind::Opaque(_)
    | TypedExprKind::JsHostBoundary(_) => false,
  }
}

/// Inspects a `TypedExpr` to determine whether it is a fusable `List<T>` HOF call,
/// returning its [`ListHofKind`] and a reference to its input list expression.
fn classify_list_hof(expr: &TypedExpr) -> Option<(ListHofKind, &TypedExpr)> {
  match &expr.kind {
    TypedExprKind::CallMethod { receiver, method, args } => {
      extract_concrete_list_elem_type(receiver.ty.as_ref())?;
      let clean = method.trim_start_matches('.').trim_start_matches(':');
      match clean {
        "map" if args.len() == 1 && is_fusable_lambda(&args[0], 1) => Some((ListHofKind::Map, receiver.as_ref())),
        "filter" if args.len() == 1 && is_fusable_lambda(&args[0], 1) => Some((ListHofKind::Filter, receiver.as_ref())),
        "foldl" | "fold" | "reduce" if args.len() == 2 && is_pure_expr(&args[0]) && is_fusable_lambda(&args[1], 2) => {
          Some((ListHofKind::Foldl, receiver.as_ref()))
        }
        _ => None,
      }
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeListFoldl,
      args,
    } if args.len() == 3 => {
      extract_concrete_list_elem_type(args[0].ty.as_ref())?;
      (is_pure_expr(&args[1]) && is_fusable_lambda(&args[2], 2)).then_some((ListHofKind::Foldl, &args[0]))
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == calcit_core::calcit::CORE_NS => {
      let base_def = callee_def.split("$mono$").next().unwrap_or_else(|| callee_def.as_ref());
      match base_def {
        "&list:map" | "map" if args.len() == 2 => {
          extract_concrete_list_elem_type(args[0].ty.as_ref())?;
          is_fusable_lambda(&args[1], 1).then_some((ListHofKind::Map, &args[0]))
        }
        "&list:filter" | "filter" if args.len() == 2 => {
          extract_concrete_list_elem_type(args[0].ty.as_ref())?;
          is_fusable_lambda(&args[1], 1).then_some((ListHofKind::Filter, &args[0]))
        }
        "foldl" | "fold" | "reduce" | "&list:foldl" if args.len() == 3 => {
          extract_concrete_list_elem_type(args[0].ty.as_ref())?;
          (is_pure_expr(&args[1]) && is_fusable_lambda(&args[2], 2)).then_some((ListHofKind::Foldl, &args[0]))
        }
        _ => None,
      }
    }
    _ => None,
  }
}

fn alloc_fresh_param(orig: &TypedParam, ty: Arc<CalcitTypeAnnotation>, synth_idx: &mut u16) -> TypedParam {
  let idx = *synth_idx;
  *synth_idx += 1;
  TypedParam {
    sym: Arc::from(format!("{}__sf_{idx}", orig.sym)),
    idx,
    ty,
  }
}

fn stmts_to_expr(
  stmts: Vec<TypedExpr>,
  fallback_ty: Arc<CalcitTypeAnnotation>,
  loc: Option<Arc<calcit_core::calcit::NodeLocation>>,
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

/// Extracts `(xs, callback_lambda, callback_loc)` from an already-validated inner
/// `map` or `filter` `TypedExpr`.
fn take_inner_unary_hof(inner: TypedExpr) -> (TypedExpr, TypedFn, Option<Arc<calcit_core::calcit::NodeLocation>>) {
  match inner.kind {
    TypedExprKind::CallMethod { receiver, mut args, .. } => {
      let fn_expr = args.remove(0);
      let fn_loc = fn_expr.location;
      let TypedExprKind::Lambda(func) = fn_expr.kind else {
        unreachable!("validated inner lambda");
      };
      (*receiver, func, fn_loc)
    }
    TypedExprKind::CallDirect { mut args, .. } => {
      let fn_expr = args.remove(1);
      let xs = args.remove(0);
      let fn_loc = fn_expr.location;
      let TypedExprKind::Lambda(func) = fn_expr.kind else {
        unreachable!("validated inner lambda");
      };
      (xs, func, fn_loc)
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

fn try_fuse_once(expr: &mut TypedExpr, synth_idx: &mut u16) -> bool {
  let Some((outer_kind, outer_input)) = classify_list_hof(expr) else {
    return false;
  };
  let Some((inner_kind, _)) = classify_list_hof(outer_input) else {
    return false;
  };

  let (rule, needed_indices) = match (outer_kind, inner_kind) {
    (ListHofKind::Map, ListHofKind::Map) => (FusionRule::MapMap, 2u16),
    (ListHofKind::Filter, ListHofKind::Filter) => (FusionRule::FilterFilter, 1u16),
    (ListHofKind::Foldl, ListHofKind::Map) => (FusionRule::FoldlMap, 3u16),
    (ListHofKind::Foldl, ListHofKind::Filter) => (FusionRule::FoldlFilter, 2u16),
    _ => return false,
  };

  if synth_idx.saturating_add(needed_indices) > STREAM_FUSION_SYNTH_IDX_LIMIT {
    return false;
  }

  let old_kind = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit));
  let (inner_expr, init_expr_opt, outer_fn_expr) = take_outer_hof(old_kind);
  let init_ty_opt = init_expr_opt.as_ref().map(|e| e.ty.clone());

  let inner_loc = inner_expr.location.clone();
  let (xs, mut inner_fn, inner_fn_loc) = take_inner_unary_hof(inner_expr);
  let outer_fn_loc = outer_fn_expr.location;
  let TypedExprKind::Lambda(mut outer_fn) = outer_fn_expr.kind else {
    unreachable!("validated outer lambda");
  };

  let xs_elem_ty = extract_concrete_list_elem_type(xs.ty.as_ref()).unwrap_or_else(|| inner_fn.params[0].ty.clone());

  let fused_lambda = match rule {
    FusionRule::MapMap => {
      let x_orig = &inner_fn.params[0];
      let y_orig = &outer_fn.params[0];
      let x_ty = merge_type_evidence(&x_orig.ty, &xs_elem_ty);
      let y_ty = merge_type_evidence(&y_orig.ty, &inner_fn.return_ty);
      let ret_ty = outer_fn.return_ty.clone();

      let x_f = alloc_fresh_param(x_orig, x_ty, synth_idx);
      let y_f = alloc_fresh_param(y_orig, y_ty, synth_idx);

      let inner_subs = HashMap::from([((x_orig.idx, x_orig.sym.clone()), x_f.clone())]);
      for e in &mut inner_fn.body {
        substitute_locals_in_expr(e, &inner_subs);
      }
      let outer_subs = HashMap::from([((y_orig.idx, y_orig.sym.clone()), y_f.clone())]);
      for e in &mut outer_fn.body {
        substitute_locals_in_expr(e, &outer_subs);
      }

      let e1_expr = stmts_to_expr(inner_fn.body, y_f.ty.clone(), inner_fn_loc.or(inner_loc));
      let let_expr = TypedExpr {
        ty: ret_ty.clone(),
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
        ty: make_plain_fn_ty(vec![x_f.ty], None, ret_ty),
        kind: TypedExprKind::Lambda(fused_fn),
        location: outer_fn_loc,
      }
    }
    FusionRule::FilterFilter => {
      let x_orig = &inner_fn.params[0];
      let y_orig = &outer_fn.params[0];
      let x_ty = merge_type_evidence(&xs_elem_ty, &merge_type_evidence(&x_orig.ty, &y_orig.ty));
      let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);

      let x_f = alloc_fresh_param(x_orig, x_ty, synth_idx);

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
        ty: make_plain_fn_ty(vec![x_f.ty], None, bool_ty),
        kind: TypedExprKind::Lambda(fused_fn),
        location: outer_fn_loc,
      }
    }
    FusionRule::FoldlMap => {
      let x_orig = &inner_fn.params[0];
      let acc_orig = &outer_fn.params[0];
      let y_orig = &outer_fn.params[1];
      let init_ty = init_ty_opt.expect("foldl init type");

      let x_ty = merge_type_evidence(&x_orig.ty, &xs_elem_ty);
      let y_ty = merge_type_evidence(&y_orig.ty, &inner_fn.return_ty);
      let acc_ty = merge_type_evidence(&acc_orig.ty, &init_ty);
      let ret_ty = merge_type_evidence(&outer_fn.return_ty, &acc_ty);

      let acc_f = alloc_fresh_param(acc_orig, acc_ty, synth_idx);
      let x_f = alloc_fresh_param(x_orig, x_ty, synth_idx);
      let y_f = alloc_fresh_param(y_orig, y_ty, synth_idx);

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

      let e1_expr = stmts_to_expr(inner_fn.body, y_f.ty.clone(), inner_fn_loc.or(inner_loc));
      let let_expr = TypedExpr {
        ty: ret_ty.clone(),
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
        ty: make_plain_fn_ty(vec![acc_f.ty, x_f.ty], None, ret_ty),
        kind: TypedExprKind::Lambda(fused_fn),
        location: outer_fn_loc,
      }
    }
    FusionRule::FoldlFilter => {
      let x_orig = &inner_fn.params[0];
      let acc_orig = &outer_fn.params[0];
      let y_orig = &outer_fn.params[1];
      let init_ty = init_ty_opt.expect("foldl init type");

      let x_ty = merge_type_evidence(&xs_elem_ty, &merge_type_evidence(&x_orig.ty, &y_orig.ty));
      let acc_ty = merge_type_evidence(&acc_orig.ty, &init_ty);
      let ret_ty = merge_type_evidence(&outer_fn.return_ty, &acc_ty);
      let bool_ty = Arc::new(CalcitTypeAnnotation::Bool);

      let acc_f = alloc_fresh_param(acc_orig, acc_ty, synth_idx);
      let x_f = alloc_fresh_param(x_orig, x_ty, synth_idx);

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
      let step_expr = stmts_to_expr(outer_fn.body, ret_ty.clone(), outer_fn_loc.clone());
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
        ty: make_plain_fn_ty(vec![acc_f.ty, x_f.ty], None, ret_ty),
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

fn fusion_rule_for(outer: ListHofKind, inner: ListHofKind) -> Option<(FusionRule, u16)> {
  match (outer, inner) {
    (ListHofKind::Map, ListHofKind::Map) => Some((FusionRule::MapMap, 2)),
    (ListHofKind::Filter, ListHofKind::Filter) => Some((FusionRule::FilterFilter, 1)),
    (ListHofKind::Foldl, ListHofKind::Map) => Some((FusionRule::FoldlMap, 3)),
    (ListHofKind::Foldl, ListHofKind::Filter) => Some((FusionRule::FoldlFilter, 2)),
    _ => None,
  }
}

fn collect_free_vars(expr: &TypedExpr, bound: &mut HashSet<LocalKey>, out: &mut HashSet<LocalKey>) {
  match &expr.kind {
    TypedExprKind::Local { sym, idx } => {
      let key = (*idx, sym.clone());
      if !bound.contains(&key) {
        out.insert(key);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      collect_free_vars(init, bound, out);
      let key = (binding.idx, binding.sym.clone());
      let inserted = bound.insert(key.clone());
      for e in body {
        collect_free_vars(e, bound, out);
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
      collect_free_vars(cond, bound, out);
      collect_free_vars(then_branch, bound, out);
      collect_free_vars(else_branch, bound, out);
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
        collect_free_vars(x, bound, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_free_vars(callee, bound, out);
      for a in args {
        collect_free_vars(a, bound, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_free_vars(receiver, bound, out);
      for a in args {
        collect_free_vars(a, bound, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_free_vars(trait_ref, bound, out);
      collect_free_vars(receiver, bound, out);
      for a in args {
        collect_free_vars(a, bound, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_free_vars(v, bound, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      collect_free_vars(target, bound, out);
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_free_vars(target, bound, out);
      for u in updates {
        collect_free_vars(&u.value, bound, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_free_vars(k, bound, out);
        collect_free_vars(v, bound, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_free_vars(scrutinee, bound, out);
      for arm in arms {
        let mut added = Vec::new();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            let key = (b.idx, b.sym.clone());
            if bound.insert(key.clone()) {
              added.push(key);
            }
          }
        }
        collect_free_vars(&arm.body, bound, out);
        for key in added {
          bound.remove(&key);
        }
      }
    }
    TypedExprKind::Lambda(func) => {
      let mut added = Vec::new();
      for p in func.params.iter().chain(func.rest_param.iter()) {
        let key = (p.idx, p.sym.clone());
        if bound.insert(key.clone()) {
          added.push(key);
        }
      }
      for e in &func.body {
        collect_free_vars(e, bound, out);
      }
      for key in added {
        bound.remove(&key);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_free_vars(target, bound, out);
      collect_free_vars(value, bound, out);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|c| collect_free_vars(c, bound, out));
    }
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => {}
  }
}

fn count_local_uses(expr: &TypedExpr, target: &LocalKey) -> usize {
  match &expr.kind {
    TypedExprKind::Local { sym, idx } => usize::from(*idx == target.0 && *sym == target.1),
    TypedExprKind::Let { binding, init, body } => {
      let mut n = count_local_uses(init, target);
      if (binding.idx, binding.sym.clone()) != *target {
        for e in body {
          n += count_local_uses(e, target);
        }
      }
      n
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => count_local_uses(cond, target) + count_local_uses(then_branch, target) + count_local_uses(else_branch, target),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().map(|x| count_local_uses(x, target)).sum(),
    TypedExprKind::CallDynamic { callee, args } => {
      count_local_uses(callee, target) + args.iter().map(|a| count_local_uses(a, target)).sum::<usize>()
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      count_local_uses(receiver, target) + args.iter().map(|a| count_local_uses(a, target)).sum::<usize>()
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      count_local_uses(trait_ref, target)
        + count_local_uses(receiver, target)
        + args.iter().map(|a| count_local_uses(a, target)).sum::<usize>()
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().map(|(_, v)| count_local_uses(v, target)).sum(),
    TypedExprKind::StructFieldGet { target: recv, .. }
    | TypedExprKind::TupleNth { tuple: recv, .. }
    | TypedExprKind::DynBox { value: recv, .. }
    | TypedExprKind::AnyBox { value: recv, .. }
    | TypedExprKind::AnyDowncast { boxed: recv, .. } => count_local_uses(recv, target),
    TypedExprKind::StructFieldUpdate { target: recv, updates } => {
      count_local_uses(recv, target) + updates.iter().map(|u| count_local_uses(&u.value, target)).sum::<usize>()
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .map(|(k, v)| count_local_uses(k, target) + count_local_uses(v, target))
      .sum(),
    TypedExprKind::Match { scrutinee, arms, .. } => {
      count_local_uses(scrutinee, target)
        + arms
          .iter()
          .map(|arm| {
            let shadowed = match &arm.pattern {
              TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| (b.idx, b.sym.clone()) == *target),
              TypedMatchPattern::Wildcard => false,
            };
            if shadowed { 0 } else { count_local_uses(&arm.body, target) }
          })
          .sum::<usize>()
    }
    TypedExprKind::Lambda(func) => {
      let shadowed = func
        .params
        .iter()
        .chain(func.rest_param.iter())
        .any(|p| (p.idx, p.sym.clone()) == *target);
      if shadowed {
        0
      } else {
        func.body.iter().map(|e| count_local_uses(e, target)).sum()
      }
    }
    TypedExprKind::ResetRef { target: ref_target, value } => count_local_uses(ref_target, target) + count_local_uses(value, target),
    TypedExprKind::JsHostBoundary(op) => {
      let mut n = 0usize;
      op.for_each_child(|c| n += count_local_uses(c, target));
      n
    }
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => 0,
  }
}

/// Checks whether `expr` is a direct consumer HOF whose input list is `Local(target)`,
/// where `(outer_kind, inner_kind)` is a valid fusion rule and `target` appears nowhere else in `expr`.
fn is_direct_hof_consumer(expr: &TypedExpr, target: &LocalKey, inner_kind: ListHofKind, synth_idx: u16) -> bool {
  let Some((outer_kind, outer_input)) = classify_list_hof(expr) else {
    return false;
  };
  let Some((_, needed)) = fusion_rule_for(outer_kind, inner_kind) else {
    return false;
  };
  if synth_idx.saturating_add(needed) > STREAM_FUSION_SYNTH_IDX_LIMIT {
    return false;
  }
  matches!(&outer_input.kind, TypedExprKind::Local { sym, idx } if *idx == target.0 && *sym == target.1)
    && count_local_uses(expr, target) == 1
}

/// Checks whether `target` can be forwarded along a straight-line `Let` / `Do` spine inside `expr`
/// to a unique, unconditionally-executed fusable HOF consumer without reordering side effects or
/// capturing any free variable of `init` under a shadowing binding.
fn can_forward_in_expr(
  expr: &TypedExpr,
  target: &LocalKey,
  inner_kind: ListHofKind,
  init_free_vars: &HashSet<LocalKey>,
  synth_idx: u16,
) -> bool {
  if is_direct_hof_consumer(expr, target, inner_kind, synth_idx) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::Let { binding, init, body } => {
      let init_uses = count_local_uses(init, target);
      let b_key = (binding.idx, binding.sym.clone());
      let body_uses: usize = if b_key == *target {
        0
      } else {
        body.iter().map(|e| count_local_uses(e, target)).sum()
      };
      if init_uses == 1 && body_uses == 0 {
        can_forward_in_expr(init, target, inner_kind, init_free_vars, synth_idx)
      } else if init_uses == 0 && body_uses == 1 && is_pure_expr(init) && !init_free_vars.contains(&b_key) {
        can_forward_in_stmts(body, target, inner_kind, init_free_vars, synth_idx)
      } else {
        false
      }
    }
    TypedExprKind::Do(stmts) => can_forward_in_stmts(stmts, target, inner_kind, init_free_vars, synth_idx),
    _ => false,
  }
}

fn can_forward_in_stmts(
  stmts: &[TypedExpr],
  target: &LocalKey,
  inner_kind: ListHofKind,
  init_free_vars: &HashSet<LocalKey>,
  synth_idx: u16,
) -> bool {
  let mut consumer_idx: Option<usize> = None;
  for (i, stmt) in stmts.iter().enumerate() {
    let uses = count_local_uses(stmt, target);
    if uses == 0 {
      if consumer_idx.is_none() && !is_pure_expr(stmt) {
        return false;
      }
    } else if uses == 1 && consumer_idx.is_none() {
      consumer_idx = Some(i);
    } else {
      return false;
    }
  }
  let Some(idx) = consumer_idx else {
    return false;
  };
  can_forward_in_expr(&stmts[idx], target, inner_kind, init_free_vars, synth_idx)
}

fn replace_hof_input(consumer: &mut TypedExpr, replacement: TypedExpr) {
  match &mut consumer.kind {
    TypedExprKind::CallMethod { receiver, .. } => {
      **receiver = replacement;
    }
    TypedExprKind::CallProc { args, .. } | TypedExprKind::CallDirect { args, .. } => {
      args[0] = replacement;
    }
    _ => unreachable!("validated HOF consumer"),
  }
}

fn forward_and_fuse_in_expr(
  expr: &mut TypedExpr,
  target: &LocalKey,
  inner_kind: ListHofKind,
  producer: TypedExpr,
  synth_idx: &mut u16,
) {
  if is_direct_hof_consumer(expr, target, inner_kind, *synth_idx) {
    replace_hof_input(expr, producer);
    while try_fuse_once(expr, synth_idx) {}
    return;
  }
  match &mut expr.kind {
    TypedExprKind::Let { init, body, .. } => {
      if count_local_uses(init, target) == 1 {
        forward_and_fuse_in_expr(init, target, inner_kind, producer, synth_idx);
      } else {
        forward_and_fuse_in_stmts(body, target, inner_kind, producer, synth_idx);
      }
    }
    TypedExprKind::Do(stmts) => {
      forward_and_fuse_in_stmts(stmts, target, inner_kind, producer, synth_idx);
    }
    _ => unreachable!("validated forwarding path"),
  }
}

fn forward_and_fuse_in_stmts(
  stmts: &mut [TypedExpr],
  target: &LocalKey,
  inner_kind: ListHofKind,
  producer: TypedExpr,
  synth_idx: &mut u16,
) {
  for stmt in stmts {
    if count_local_uses(stmt, target) == 1 {
      forward_and_fuse_in_expr(stmt, target, inner_kind, producer, synth_idx);
      return;
    }
  }
  unreachable!("validated forwarding path in stmts");
}

/// Fuses a single-use `let`-bound `map`/`filter` producer into its downstream `map`/`filter`/`foldl`
/// consumer when the binding is used exactly once on a straight-line spine without crossing into
/// branches, lambdas, or impure intervening expressions.
fn try_fuse_let_bound_hof(expr: &mut TypedExpr, synth_idx: &mut u16) -> bool {
  let TypedExprKind::Let { binding, init, body } = &expr.kind else {
    return false;
  };
  let Some((inner_kind @ (ListHofKind::Map | ListHofKind::Filter), _)) = classify_list_hof(init) else {
    return false;
  };
  let target = (binding.idx, binding.sym.clone());
  let mut bound = HashSet::new();
  let mut init_free_vars = HashSet::new();
  collect_free_vars(init, &mut bound, &mut init_free_vars);
  if !can_forward_in_stmts(body, &target, inner_kind, &init_free_vars, *synth_idx) {
    return false;
  }

  let old_ty = expr.ty.clone();
  let old_loc = expr.location.clone();
  let old_kind = std::mem::replace(&mut expr.kind, TypedExprKind::Literal(TypedLiteral::Unit));
  let TypedExprKind::Let { init, mut body, .. } = old_kind else {
    unreachable!("matched Let");
  };
  forward_and_fuse_in_stmts(&mut body, &target, inner_kind, *init, synth_idx);
  *expr = stmts_to_expr(body, old_ty, old_loc);
  true
}

#[cfg(test)]
mod tests {
  use super::*;
  use calcit_core::call_stack::CallStackList;
  use calcit_core::program;
  use calcit_core::runner::preprocess;
  use calcit_core::typed_ir::lower_compiled_program;
  use wasmtime::{Engine, Instance, Module as WasmModule, Store};

  struct RunMetrics {
    result: f64,
    live_allocs: i32,
    total_allocs: i32,
  }

  fn lower_snapshot_to_typed(snapshot_text: &str, ns: &str, defs: &[&str]) -> TypedProgram {
    let edn = cirru_edn::parse(snapshot_text).expect("parse snapshot");
    let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = calcit_core::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from([ns.to_owned()]);
    preprocess::set_project_namespaces(&project_ns);
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = program::extract_program_data(&snap).expect("extract program data");
    }
    let core_warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(
      calcit_core::calcit::CORE_NS,
      calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    for def in defs {
      preprocess::ensure_ns_def_compiled(ns, def, &warnings, &CallStackList::default())
        .unwrap_or_else(|e| panic!("preprocess {ns}/{def} failed: {e}"));
    }
    let project_warnings: Vec<_> = warnings
      .borrow()
      .iter()
      .filter(|w| w.location().ns.as_ref() == ns)
      .cloned()
      .collect();
    assert!(
      project_warnings.is_empty(),
      "unexpected preprocess warnings in {ns}: {project_warnings:?}"
    );
    let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR")
  }

  fn compile_and_run_f64(snapshot_text: &str, ns: &str, defs: &[&str]) -> (TypedProgram, RunMetrics) {
    let _guard = program::lock_program_test_state();
    let typed = lower_snapshot_to_typed(snapshot_text, ns, defs);
    let prepared = prepare_typed_program_for_perceus(&typed).expect("prepare typed program");
    let wasm_bytes = emit_perceus_wasm_module(
      &typed,
      &PerceusWasmOptions {
        entry: Some((ns.to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit full perceus wasm module");

    let engine = Engine::default();
    let module = WasmModule::new(&engine, &wasm_bytes).expect("compile wasm module in wasmtime");
    let mut store = Store::new(&engine, ());
    let instance = Instance::new(&mut store, &module, &[]).expect("instantiate wasm module");
    let result = instance
      .get_typed_func::<(), f64>(&mut store, "main")
      .expect("get exported main () -> f64")
      .call(&mut store, ())
      .expect("execute main");
    let live_allocs = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
      .expect("get __perceus_live_allocs")
      .call(&mut store, ())
      .expect("call __perceus_live_allocs");
    let total_allocs = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_total_allocs")
      .expect("get __perceus_total_allocs")
      .call(&mut store, ())
      .expect("call __perceus_total_allocs");

    (
      prepared,
      RunMetrics {
        result,
        live_allocs,
        total_allocs,
      },
    )
  }

  fn count_hof_calls_in_expr(expr: &TypedExpr) -> (usize, usize, usize) {
    let mut maps = 0usize;
    let mut filters = 0usize;
    let mut foldls = 0usize;
    match &expr.kind {
      TypedExprKind::CallMethod { receiver, method, args } => {
        let clean = method.trim_start_matches('.').trim_start_matches(':');
        match clean {
          "map" => maps += 1,
          "filter" => filters += 1,
          "foldl" | "fold" | "reduce" => foldls += 1,
          _ => {}
        }
        let (m, f, fl) = count_hof_calls_in_expr(receiver);
        maps += m;
        filters += f;
        foldls += fl;
        for a in args {
          let (m, f, fl) = count_hof_calls_in_expr(a);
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
          let (m, f, fl) = count_hof_calls_in_expr(a);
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
        if callee_ns.as_ref() == calcit_core::calcit::CORE_NS {
          match callee_def.as_ref() {
            "map" | "&list:map" => maps += 1,
            "filter" | "&list:filter" => filters += 1,
            "foldl" | "fold" | "reduce" | "&list:foldl" => foldls += 1,
            _ => {}
          }
        }
        for a in args {
          let (m, f, fl) = count_hof_calls_in_expr(a);
          maps += m;
          filters += f;
          foldls += fl;
        }
      }
      TypedExprKind::Let { init, body, .. } => {
        let (m, f, fl) = count_hof_calls_in_expr(init);
        maps += m;
        filters += f;
        foldls += fl;
        for e in body {
          let (m, f, fl) = count_hof_calls_in_expr(e);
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
          let (m, f, fl) = count_hof_calls_in_expr(sub);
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
          let (m, f, fl) = count_hof_calls_in_expr(x);
          maps += m;
          filters += f;
          foldls += fl;
        }
      }
      TypedExprKind::CallDynamic { callee, args } => {
        let (m, f, fl) = count_hof_calls_in_expr(callee);
        maps += m;
        filters += f;
        foldls += fl;
        for a in args {
          let (m, f, fl) = count_hof_calls_in_expr(a);
          maps += m;
          filters += f;
          foldls += fl;
        }
      }
      TypedExprKind::Lambda(func) => {
        for e in &func.body {
          let (m, f, fl) = count_hof_calls_in_expr(e);
          maps += m;
          filters += f;
          foldls += fl;
        }
      }
      TypedExprKind::Match { scrutinee, arms, .. } => {
        let (m, f, fl) = count_hof_calls_in_expr(scrutinee);
        maps += m;
        filters += f;
        foldls += fl;
        for arm in arms {
          let (m, f, fl) = count_hof_calls_in_expr(&arm.body);
          maps += m;
          filters += f;
          foldls += fl;
        }
      }
      _ => {}
    }
    (maps, filters, foldls)
  }

  fn count_hof_calls_in_def(program: &TypedProgram, ns: &str, def_name: &str) -> (usize, usize, usize) {
    let def = &program.modules[ns].defs[def_name];
    let TypedDefKind::Function(tf) = &def.kind else {
      panic!("expected function def {ns}/{def_name}");
    };
    tf.body.iter().fold((0, 0, 0), |(am, af, afl), e| {
      let (m, f, fl) = count_hof_calls_in_expr(e);
      (am + m, af + f, afl + fl)
    })
  }

  fn build_single_main_snapshot(body_code: &str) -> String {
    format!(
      r#"{{}} (:package |app)
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'app.main
    %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
{body_code}
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#
    )
  }

  #[test]
  fn fuses_three_stage_filter_map_foldl_zero_intermediate_allocs() {
    // Pipeline: [1..8] |> filter (even) |> map (* 3 + 1) |> foldl (+ acc y)
    // Even elements: 2, 4, 6, 8 -> mapped: 7, 13, 19, 25 -> sum = 64.
    let snap = build_single_main_snapshot(
      r#"            let
                xs $ [] 1 2 3 4 5 6 7 8
              foldl
                map
                  filter xs $ fn (x) (= (&number:rem x 2) 0)
                  fn (y) (+ (* y 3) 1)
                , 0
                fn (acc v) (+ acc v)"#,
    );
    let (prepared, metrics) = compile_and_run_f64(&snap, "app.main", &["main!"]);
    assert_eq!(metrics.result, 64.0, "filter -> map -> foldl must produce 64.0");
    assert_eq!(metrics.live_allocs, 0, "zero leaks after fused 3-stage pipeline");
    assert_eq!(
      count_hof_calls_in_def(&prepared, "app.main", "main!"),
      (0, 0, 1),
      "filter -> map -> foldl must fuse into a single foldl with 0 map/filter calls"
    );
    // Only the initial input list `xs` should be allocated (no intermediate filter/map lists).
    assert_eq!(
      metrics.total_allocs, 1,
      "fused 3-stage pipeline should allocate only the input list, got {} allocs",
      metrics.total_allocs
    );
  }

  #[test]
  fn fuses_method_chained_filter_map_foldl() {
    // Method syntax: (-> xs (.filter ...) (.map ...) (.fold 10 ...))
    // Input: [1 2 3 4 5], > 2 => [3 4 5], * 2 => [6 8 10], sum + 10 = 34.
    let snap = build_single_main_snapshot(
      r#"            let
                xs $ [] 1 2 3 4 5
              .fold
                .map
                  .filter xs $ fn (x) (> x 2)
                  fn (y) (* y 2)
                , 10
                fn (acc v) (+ acc v)"#,
    );
    let (prepared, metrics) = compile_and_run_f64(&snap, "app.main", &["main!"]);
    assert_eq!(metrics.result, 34.0);
    assert_eq!(metrics.live_allocs, 0);
    assert_eq!(count_hof_calls_in_def(&prepared, "app.main", "main!"), (0, 0, 1));
    assert_eq!(metrics.total_allocs, 1, "only input list should be allocated");
  }

  #[test]
  fn fuses_map_map_pipeline() {
    // map(map([1 2 3 4], x -> x + 1), y -> y * 10) => [20 30 40 50], sum via nth = 140.
    let snap = build_single_main_snapshot(
      r#"            let
                xs $ [] 1 2 3 4
                ys $ map
                  map xs $ fn (x) (+ x 1)
                  fn (y) (* y 10)
              + (&list:nth ys 0) (&list:nth ys 1) (&list:nth ys 2) (&list:nth ys 3)"#,
    );
    let (prepared, metrics) = compile_and_run_f64(&snap, "app.main", &["main!"]);
    assert_eq!(metrics.result, 140.0);
    assert_eq!(metrics.live_allocs, 0);
    assert_eq!(
      count_hof_calls_in_def(&prepared, "app.main", "main!"),
      (1, 0, 0),
      "map -> map must fuse into a single map call"
    );
  }

  #[test]
  fn fuses_filter_filter_pipeline() {
    // filter(filter([1..10], x -> x > 3), y -> y % 2 == 0) => [4 6 8 10], count = 4, sum = 28.
    let snap = build_single_main_snapshot(
      r#"            let
                xs $ [] 1 2 3 4 5 6 7 8 9 10
                ys $ filter
                  filter xs $ fn (x) (> x 3)
                  fn (y) (= (&number:rem y 2) 0)
              + (count ys) (&list:nth ys 0) (&list:nth ys 1) (&list:nth ys 2) (&list:nth ys 3)"#,
    );
    let (prepared, metrics) = compile_and_run_f64(&snap, "app.main", &["main!"]);
    assert_eq!(metrics.result, 32.0);
    assert_eq!(metrics.live_allocs, 0);
    assert_eq!(
      count_hof_calls_in_def(&prepared, "app.main", "main!"),
      (0, 1, 0),
      "filter -> filter must fuse into a single filter call"
    );
  }

  #[test]
  fn skips_foldl_fusion_when_init_is_impure() {
    // `compute-init` is a CallDirect (not guaranteed pure), so foldl(map(...), (compute-init), ...)
    // must NOT fuse, while still computing the exact expected result.
    let snap = r#"{} (:package |app)
  :entries $ {} $ :default
    {} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {}
      :modules $ []
      :type-slots $ {}
  :files $ {} $ 'app.main
    %{} 'FileEntry
      :defs $ {}
        'compute-init $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn compute-init ()
            , 100
          :examples $ []
          :schema $ quote $ Fn (-> Number)
        'main! $ %{} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
            let
                xs $ [] 1 2 3
              foldl
                map xs $ fn (x) (* x 2)
                compute-init
                fn (acc v) (+ acc v)
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#;
    let (prepared, metrics) = compile_and_run_f64(snap, "app.main", &["compute-init", "main!"]);
    assert_eq!(metrics.result, 112.0);
    assert_eq!(metrics.live_allocs, 0);
    assert_eq!(
      count_hof_calls_in_def(&prepared, "app.main", "main!"),
      (1, 0, 1),
      "foldl with impure CallDirect init must not be fused"
    );
  }

  #[test]
  fn fuses_pipeline_with_heap_strings_and_captured_locals() {
    // Verifies Perceus RC balance (0 leaks) when fusing filter -> map -> foldl over heap Strings
    // with captured outer locals and inner let bindings.
    let snap = build_single_main_snapshot(
      r#"            let
                min-len 2
                bonus 10
                xs $ [] |a |bb |ccc |d |eeee
              foldl
                map
                  filter xs $ fn (s)
                    let
                        n (count s)
                      >= n min-len
                  fn (s)
                    let
                        n (count s)
                      + n bonus
                , 0
                fn (acc v) (+ acc v)"#,
    );
    // Kept: "bb" (2+10=12), "ccc" (3+10=13), "eeee" (4+10=14) => 39.
    let (prepared, metrics) = compile_and_run_f64(&snap, "app.main", &["main!"]);
    assert_eq!(metrics.result, 39.0);
    assert_eq!(metrics.live_allocs, 0, "zero leaks with heap strings and captured locals");
    assert_eq!(count_hof_calls_in_def(&prepared, "app.main", "main!"), (0, 0, 1));
  }

  #[test]
  fn fuses_single_use_let_bound_three_stage_filter_map_foldl() {
    let snap = build_single_main_snapshot(
      r#"            let
                xs $ [] 1 2 3 4 5 6 7 8
                evens $ filter xs $ fn (x) (= (&number:rem x 2) 0)
                scaled $ map evens $ fn (y) (+ (* y 3) 1)
              foldl scaled 0 $ fn (acc v) (+ acc v)"#,
    );
    let (prepared, metrics) = compile_and_run_f64(&snap, "app.main", &["main!"]);
    assert_eq!(metrics.result, 64.0);
    assert_eq!(metrics.live_allocs, 0);
    assert_eq!(count_hof_calls_in_def(&prepared, "app.main", "main!"), (0, 0, 1));
    assert_eq!(metrics.total_allocs, 1, "only input list should be allocated");
  }

  #[test]
  fn fuses_single_use_let_bound_map_map_and_interleaved_pure_let() {
    let snap = build_single_main_snapshot(
      r#"            let
                xs $ [] 1 2 3 4
                step1 $ map xs $ fn (x) (+ x 1)
                bonus 10
                step2 $ map step1 $ fn (y) (* y bonus)
              + (&list:nth step2 0) (&list:nth step2 1) (&list:nth step2 2) (&list:nth step2 3)"#,
    );
    let (prepared, metrics) = compile_and_run_f64(&snap, "app.main", &["main!"]);
    assert_eq!(metrics.result, 140.0);
    assert_eq!(metrics.live_allocs, 0);
    assert_eq!(count_hof_calls_in_def(&prepared, "app.main", "main!"), (1, 0, 0));
  }

  #[test]
  fn skips_let_bound_fusion_on_multi_use_and_inner_lambda_capture() {
    let multi_use = build_single_main_snapshot(
      r#"            let
                xs $ [] 1 2 3 4
                ys $ map xs $ fn (x) (* x 2)
              + (count ys) (foldl ys 0 $ fn (acc v) (+ acc v))"#,
    );
    let (prepared_multi, metrics_multi) = compile_and_run_f64(&multi_use, "app.main", &["main!"]);
    assert_eq!(metrics_multi.result, 24.0);
    assert_eq!(metrics_multi.live_allocs, 0);
    assert_eq!(
      count_hof_calls_in_def(&prepared_multi, "app.main", "main!"),
      (1, 0, 1),
      "multi-use let-bound map must not be fused"
    );

    let inner_lambda = build_single_main_snapshot(
      r#"            let
                xs $ [] 1 2 3
                ys $ map xs $ fn (x) (* x 10)
                outer $ [] 1 2
              foldl outer 0 $ fn (acc _) (+ acc (foldl ys 0 $ fn (a b) (+ a b)))"#,
    );
    let (prepared_inner, metrics_inner) = compile_and_run_f64(&inner_lambda, "app.main", &["main!"]);
    assert_eq!(metrics_inner.result, 120.0);
    assert_eq!(metrics_inner.live_allocs, 0);
    assert_eq!(
      count_hof_calls_in_def(&prepared_inner, "app.main", "main!"),
      (1, 0, 2),
      "let-bound map captured by inner lambda must not be forwarded into inner loop"
    );
  }
}
