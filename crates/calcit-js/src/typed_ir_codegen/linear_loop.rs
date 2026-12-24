//! Copy-on-write (COW) linear accumulator specialization for tail-recursive `loop` / `defn` in JS.
//!
//! When a `List`, `Map`, or `Set` parameter of a tail-recursive function never escapes on any
//! path that reaches `recur` (i.e. it is only queried via non-aliasing reads and updated in its
//! own `recur` slot), we track a boolean ownership flag `let $own = false;`. On the first update
//! when `!$own`, the container is shallow-cloned once and `$own` becomes `true`; all subsequent
//! loop iterations mutate the privately owned container in O(1), preserving 100% functional
//! immutability for external callers while eliminating O(N^2) copying.

use std::fmt::Write as _;

use calcit_core::calcit::{CORE_NS, CalcitProc, CalcitTypeAnnotation};
use calcit_core::typed_ir::{TypedExpr, TypedExprKind, TypedFn, TypedMatchArm, TypedMatchPattern, TypedParam};

use super::EmitContext;
use super::defs::{expr_has_recur, exprs_mutate_local};
use super::expr::emit_expr;
use super::nominal::{is_primitive_js_key_type, is_primitive_map_key};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LinearCollKind {
  List,
  PrimMap,
  GenMap,
  PrimSet,
  GenSet,
}

#[derive(Clone)]
pub(super) struct LinearParamSlot {
  pub(super) param: TypedParam,
  pub(super) kind: LinearCollKind,
  pub(super) own_flag_ident: String,
}

pub(super) enum LinearUpdateOp<'a> {
  ListAppend(&'a TypedExpr),
  ListAssoc(&'a [TypedExpr]),
  PrimMapAssoc(&'a [TypedExpr]),
  GenMapAssoc(&'a [TypedExpr]),
  PrimMapDissoc(&'a [TypedExpr]),
  GenMapDissoc(&'a [TypedExpr]),
  PrimMapMerge(&'a [TypedExpr]),
  GenMapMerge(&'a [TypedExpr]),
  PrimSetInclude(&'a [TypedExpr]),
  GenSetInclude(&'a [TypedExpr]),
  PrimSetExclude(&'a [TypedExpr]),
  GenSetExclude(&'a [TypedExpr]),
}

impl<'a> LinearUpdateOp<'a> {
  fn operands(&self) -> &'a [TypedExpr] {
    match self {
      Self::ListAppend(v) => std::slice::from_ref(v),
      Self::ListAssoc(xs)
      | Self::PrimMapAssoc(xs)
      | Self::GenMapAssoc(xs)
      | Self::PrimMapDissoc(xs)
      | Self::GenMapDissoc(xs)
      | Self::PrimMapMerge(xs)
      | Self::GenMapMerge(xs)
      | Self::PrimSetInclude(xs)
      | Self::GenSetInclude(xs)
      | Self::PrimSetExclude(xs)
      | Self::GenSetExclude(xs) => xs,
    }
  }
}

fn classify_coll_type(ty: &std::sync::Arc<CalcitTypeAnnotation>) -> Option<LinearCollKind> {
  use CalcitTypeAnnotation as T;
  match T::expand_schema_alias(ty).as_ref() {
    T::List(_) => Some(LinearCollKind::List),
    T::Map(k, _) => Some(if is_primitive_js_key_type(k) {
      LinearCollKind::PrimMap
    } else {
      LinearCollKind::GenMap
    }),
    T::Set(el) => Some(if is_primitive_js_key_type(el) {
      LinearCollKind::PrimSet
    } else {
      LinearCollKind::GenSet
    }),
    _ => None,
  }
}

pub(super) fn is_local_param(expr: &TypedExpr, param: &TypedParam) -> bool {
  matches!(&expr.kind, TypedExprKind::Local { sym, idx } if *idx == param.idx && sym == &param.sym)
}

fn is_same_param(a: &TypedParam, b: &TypedParam) -> bool {
  a.idx == b.idx && a.sym == b.sym
}

fn arm_shadows_param(arm: &TypedMatchArm, param: &TypedParam) -> bool {
  match &arm.pattern {
    TypedMatchPattern::Variant { bindings, .. } => bindings.iter().any(|b| is_same_param(b, param)),
    TypedMatchPattern::Wildcard => false,
  }
}

fn expr_mentions_local(expr: &TypedExpr, param: &TypedParam) -> bool {
  match &expr.kind {
    TypedExprKind::Local { sym, idx } => *idx == param.idx && sym == &param.sym,
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Opaque(_) => false,
    TypedExprKind::Lambda(f) => {
      let shadowed = f.params.iter().chain(f.rest_param.iter()).any(|p| is_same_param(p, param));
      !shadowed && f.body.iter().any(|e| expr_mentions_local(e, param))
    }
    TypedExprKind::Let { binding, init, body } => {
      expr_mentions_local(init, param) || (!is_same_param(binding, param) && body.iter().any(|e| expr_mentions_local(e, param)))
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_mentions_local(cond, param) || expr_mentions_local(then_branch, param) || expr_mentions_local(else_branch, param),
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().any(|x| expr_mentions_local(x, param)),
    TypedExprKind::CallDynamic { callee, args } => {
      expr_mentions_local(callee, param) || args.iter().any(|a| expr_mentions_local(a, param))
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      expr_mentions_local(receiver, param) || args.iter().any(|a| expr_mentions_local(a, param))
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      expr_mentions_local(trait_ref, param)
        || expr_mentions_local(receiver, param)
        || args.iter().any(|a| expr_mentions_local(a, param))
    }
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().any(|(_, v)| expr_mentions_local(v, param)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_mentions_local(target, param),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_mentions_local(target, param) || updates.iter().any(|u| expr_mentions_local(&u.value, param))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_mentions_local(scrutinee, param)
        || arms
          .iter()
          .any(|a| !arm_shadows_param(a, param) && expr_mentions_local(&a.body, param))
    }
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .any(|(k, v)| expr_mentions_local(k, param) || expr_mentions_local(v, param)),
    TypedExprKind::ResetRef { target, value } => expr_mentions_local(target, param) || expr_mentions_local(value, param),
    TypedExprKind::JsHostBoundary(op) => {
      let mut hit = false;
      op.for_each_child(|child| {
        if !hit && expr_mentions_local(child, param) {
          hit = true;
        }
      });
      hit
    }
  }
}

fn is_non_escaping_read_method(method: &str) -> bool {
  matches!(
    method,
    "len"
      | "count"
      | "empty?"
      | "contains?"
      | "contains-key?"
      | "contains-index?"
      | "includes?"
      | "get"
      | "nth"
      | "first"
      | "last"
      | "index-of"
  )
}

fn is_non_escaping_read_proc(proc: CalcitProc) -> bool {
  use CalcitProc::*;
  matches!(
    proc,
    NativeListCount
      | NativeListEmpty
      | NativeListNth
      | NativeListFirst
      | NativeListLast
      | NativeListContains
      | NativeListIncludes
      | NativeMapCount
      | NativeMapEmpty
      | NativeMapGet
      | NativeMapContains
      | NativeMapIncludes
      | NativeSetCount
      | NativeSetEmpty
      | NativeSetIncludes
  )
}

/// Returns `true` when `expr` only inspects `param` through eager, non-aliasing container reads
/// and never stores, returns, aliases, or captures `param` in a closure.
fn expr_non_escaping(expr: &TypedExpr, param: &TypedParam) -> bool {
  if !expr_mentions_local(expr, param) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::Local { .. }
    | TypedExprKind::Lambda(_)
    | TypedExprKind::JsHostBoundary(_)
    | TypedExprKind::ResetRef { .. }
    | TypedExprKind::Opaque(_)
    | TypedExprKind::TraitCall { .. }
    | TypedExprKind::CallDynamic { .. } => false,
    TypedExprKind::CallMethod { receiver, method, args } => {
      if is_local_param(receiver, param) {
        is_non_escaping_read_method(method.as_ref()) && args.iter().all(|a| expr_non_escaping(a, param))
      } else {
        expr_non_escaping(receiver, param) && args.iter().all(|a| expr_non_escaping(a, param))
      }
    }
    TypedExprKind::CallProc { proc, args } => {
      if args.first().is_some_and(|first| is_local_param(first, param)) {
        is_non_escaping_read_proc(*proc) && args[1..].iter().all(|a| expr_non_escaping(a, param))
      } else {
        args.iter().all(|a| expr_non_escaping(a, param))
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&try-catch" {
        false
      } else {
        args.iter().all(|a| expr_non_escaping(a, param))
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => expr_non_escaping(cond, param) && expr_non_escaping(then_branch, param) && expr_non_escaping(else_branch, param),
    TypedExprKind::Do(xs)
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. }
    | TypedExprKind::EnumConstruct { payloads: xs, .. } => xs.iter().all(|x| expr_non_escaping(x, param)),
    TypedExprKind::MapLiteral { entries, .. } => entries
      .iter()
      .all(|(k, v)| expr_non_escaping(k, param) && expr_non_escaping(v, param)),
    TypedExprKind::StructConstruct { fields, .. } => fields.iter().all(|(_, v)| expr_non_escaping(v, param)),
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => expr_non_escaping(target, param),
    TypedExprKind::StructFieldUpdate { target, updates } => {
      expr_non_escaping(target, param) && updates.iter().all(|u| expr_non_escaping(&u.value, param))
    }
    TypedExprKind::Let { binding, init, body } => {
      expr_non_escaping(init, param) && (is_same_param(binding, param) || body.iter().all(|e| expr_non_escaping(e, param)))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_non_escaping(scrutinee, param)
        && arms
          .iter()
          .all(|arm| arm_shadows_param(arm, param) || expr_non_escaping(&arm.body, param))
    }
    TypedExprKind::Literal(_) | TypedExprKind::GlobalRef { .. } | TypedExprKind::TypeValue(_) | TypedExprKind::Recur(_) => false,
  }
}

pub(super) fn match_linear_update<'a>(expr: &'a TypedExpr, param: &TypedParam, kind: LinearCollKind) -> Option<LinearUpdateOp<'a>> {
  match (&expr.kind, kind) {
    (TypedExprKind::CallMethod { receiver, method, args }, LinearCollKind::List)
      if is_local_param(receiver, param) && method.as_ref() == "append" && args.len() == 1 =>
    {
      Some(LinearUpdateOp::ListAppend(&args[0]))
    }
    (
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeListAppend,
        args,
      },
      LinearCollKind::List,
    ) if args.len() == 2 && is_local_param(&args[0], param) => Some(LinearUpdateOp::ListAppend(&args[1])),
    (TypedExprKind::CallMethod { receiver, method, args }, LinearCollKind::List)
      if is_local_param(receiver, param) && method.as_ref() == "assoc" && args.len() == 2 =>
    {
      Some(LinearUpdateOp::ListAssoc(args))
    }
    (
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeListAssoc,
        args,
      },
      LinearCollKind::List,
    ) if args.len() == 3 && is_local_param(&args[0], param) => Some(LinearUpdateOp::ListAssoc(&args[1..])),
    (TypedExprKind::CallMethod { receiver, method, args }, LinearCollKind::PrimMap | LinearCollKind::GenMap)
      if is_local_param(receiver, param) && method.as_ref() == "assoc" && args.len() >= 2 && args.len().is_multiple_of(2) =>
    {
      let all_prim = args.as_chunks::<2>().0.iter().all(|kv| is_primitive_map_key(receiver, &kv[0]));
      Some(if all_prim {
        LinearUpdateOp::PrimMapAssoc(args)
      } else {
        LinearUpdateOp::GenMapAssoc(args)
      })
    }
    (
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeMapAssoc,
        args,
      },
      LinearCollKind::PrimMap | LinearCollKind::GenMap,
    ) if args.len() >= 3 && !args.len().is_multiple_of(2) && is_local_param(&args[0], param) => {
      let kvs = &args[1..];
      let all_prim = kvs.as_chunks::<2>().0.iter().all(|kv| is_primitive_map_key(&args[0], &kv[0]));
      Some(if all_prim {
        LinearUpdateOp::PrimMapAssoc(kvs)
      } else {
        LinearUpdateOp::GenMapAssoc(kvs)
      })
    }
    (TypedExprKind::CallMethod { receiver, method, args }, LinearCollKind::PrimMap | LinearCollKind::GenMap)
      if is_local_param(receiver, param) && method.as_ref() == "dissoc" && !args.is_empty() =>
    {
      let all_prim = args.iter().all(|k| is_primitive_map_key(receiver, k));
      Some(if all_prim {
        LinearUpdateOp::PrimMapDissoc(args)
      } else {
        LinearUpdateOp::GenMapDissoc(args)
      })
    }
    (
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeMapDissoc,
        args,
      },
      LinearCollKind::PrimMap | LinearCollKind::GenMap,
    ) if args.len() >= 2 && is_local_param(&args[0], param) => {
      let ks = &args[1..];
      let all_prim = ks.iter().all(|k| is_primitive_map_key(&args[0], k));
      Some(if all_prim {
        LinearUpdateOp::PrimMapDissoc(ks)
      } else {
        LinearUpdateOp::GenMapDissoc(ks)
      })
    }
    (TypedExprKind::CallMethod { receiver, method, args }, LinearCollKind::PrimMap | LinearCollKind::GenMap)
      if is_local_param(receiver, param) && method.as_ref() == "merge" && !args.is_empty() =>
    {
      let all_prim = kind == LinearCollKind::PrimMap && args.iter().all(|m| classify_coll_type(&m.ty) == Some(LinearCollKind::PrimMap));
      Some(if all_prim {
        LinearUpdateOp::PrimMapMerge(args)
      } else {
        LinearUpdateOp::GenMapMerge(args)
      })
    }
    (
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeMerge,
        args,
      },
      LinearCollKind::PrimMap | LinearCollKind::GenMap,
    ) if args.len() == 2 && is_local_param(&args[0], param) => {
      let others = &args[1..];
      let all_prim = kind == LinearCollKind::PrimMap && classify_coll_type(&args[1].ty) == Some(LinearCollKind::PrimMap);
      Some(if all_prim {
        LinearUpdateOp::PrimMapMerge(others)
      } else {
        LinearUpdateOp::GenMapMerge(others)
      })
    }
    (TypedExprKind::CallMethod { receiver, method, args }, LinearCollKind::PrimSet | LinearCollKind::GenSet)
      if is_local_param(receiver, param) && method.as_ref() == "include" && !args.is_empty() =>
    {
      let all_prim = kind == LinearCollKind::PrimSet || args.iter().all(|x| is_primitive_js_key_type(&x.ty));
      Some(if all_prim {
        LinearUpdateOp::PrimSetInclude(args)
      } else {
        LinearUpdateOp::GenSetInclude(args)
      })
    }
    (
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeInclude,
        args,
      },
      LinearCollKind::PrimSet | LinearCollKind::GenSet,
    ) if args.len() >= 2 && is_local_param(&args[0], param) => {
      let xs = &args[1..];
      let all_prim = kind == LinearCollKind::PrimSet || xs.iter().all(|x| is_primitive_js_key_type(&x.ty));
      Some(if all_prim {
        LinearUpdateOp::PrimSetInclude(xs)
      } else {
        LinearUpdateOp::GenSetInclude(xs)
      })
    }
    (TypedExprKind::CallMethod { receiver, method, args }, LinearCollKind::PrimSet | LinearCollKind::GenSet)
      if is_local_param(receiver, param) && method.as_ref() == "exclude" && !args.is_empty() =>
    {
      let all_prim = kind == LinearCollKind::PrimSet || args.iter().all(|x| is_primitive_js_key_type(&x.ty));
      Some(if all_prim {
        LinearUpdateOp::PrimSetExclude(args)
      } else {
        LinearUpdateOp::GenSetExclude(args)
      })
    }
    (
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeExclude,
        args,
      },
      LinearCollKind::PrimSet | LinearCollKind::GenSet,
    ) if args.len() >= 2 && is_local_param(&args[0], param) => {
      let xs = &args[1..];
      let all_prim = kind == LinearCollKind::PrimSet || xs.iter().all(|x| is_primitive_js_key_type(&x.ty));
      Some(if all_prim {
        LinearUpdateOp::PrimSetExclude(xs)
      } else {
        LinearUpdateOp::GenSetExclude(xs)
      })
    }
    _ => None,
  }
}

fn body_preserves_linear_param(
  body: &[TypedExpr],
  param: &TypedParam,
  param_idx: usize,
  kind: LinearCollKind,
  saw_update: &mut bool,
) -> bool {
  let Some((last, prefix)) = body.split_last() else {
    return true;
  };
  prefix.iter().all(|e| expr_non_escaping(e, param)) && tail_preserves_linear_param(last, param, param_idx, kind, saw_update)
}

fn tail_preserves_linear_param(
  expr: &TypedExpr,
  param: &TypedParam,
  param_idx: usize,
  kind: LinearCollKind,
  saw_update: &mut bool,
) -> bool {
  match &expr.kind {
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_non_escaping(cond, param)
        && tail_preserves_linear_param(then_branch, param, param_idx, kind, saw_update)
        && tail_preserves_linear_param(else_branch, param, param_idx, kind, saw_update)
    }
    TypedExprKind::Do(items) => body_preserves_linear_param(items, param, param_idx, kind, saw_update),
    TypedExprKind::Let { binding, init, body } => {
      expr_non_escaping(init, param)
        && (is_same_param(binding, param) || body_preserves_linear_param(body, param, param_idx, kind, saw_update))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_non_escaping(scrutinee, param)
        && arms
          .iter()
          .all(|arm| arm_shadows_param(arm, param) || tail_preserves_linear_param(&arm.body, param, param_idx, kind, saw_update))
    }
    TypedExprKind::Recur(args) => {
      for (idx, arg) in args.iter().enumerate() {
        if idx != param_idx && !expr_non_escaping(arg, param) {
          return false;
        }
      }
      let Some(slot_arg) = args.get(param_idx) else {
        return true;
      };
      if is_local_param(slot_arg, param) {
        true
      } else if let Some(op) = match_linear_update(slot_arg, param, kind) {
        if op.operands().iter().all(|a| expr_non_escaping(a, param)) {
          *saw_update = true;
          true
        } else {
          false
        }
      } else {
        expr_non_escaping(slot_arg, param)
      }
    }
    _ => !expr_has_recur(expr),
  }
}

pub(super) fn analyze_linear_loop_params(typed_fn: &TypedFn, ctx: &mut EmitContext<'_>) -> Vec<Option<LinearParamSlot>> {
  if typed_fn.is_async || typed_fn.rest_param.is_some() {
    return Vec::new();
  }
  let mut slots = Vec::with_capacity(typed_fn.params.len());
  let mut any_some = false;
  for (param_idx, param) in typed_fn.params.iter().enumerate() {
    if param.sym.as_ref() == "_" {
      slots.push(None);
      continue;
    }
    let Some(kind) = classify_coll_type(&param.ty) else {
      slots.push(None);
      continue;
    };
    if exprs_mutate_local(&typed_fn.body, param) {
      slots.push(None);
      continue;
    }
    let mut saw_update = false;
    if body_preserves_linear_param(&typed_fn.body, param, param_idx, kind, &mut saw_update) && saw_update {
      let own_flag_ident = ctx.fresh_tmp("own");
      any_some = true;
      slots.push(Some(LinearParamSlot {
        param: param.clone(),
        kind,
        own_flag_ident,
      }));
    } else {
      slots.push(None);
    }
  }
  if any_some { slots } else { Vec::new() }
}

pub(super) fn emit_own_flag_decls(slots: &[Option<LinearParamSlot>], indent: usize, out: &mut String) {
  let pad = " ".repeat(indent);
  for slot in slots.iter().flatten() {
    let _ = writeln!(out, "{pad}let {} = false;", slot.own_flag_ident);
  }
}

pub(super) fn emit_linear_recur(
  args: &[TypedExpr],
  fixed_params: &[(String, bool)],
  slots: &[Option<LinearParamSlot>],
  indent: usize,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  enum PlannedSlot {
    Noop,
    Assign {
      lhs: String,
      tmp: String,
      reset_own: Option<String>,
    },
    ListAppend {
      lhs: String,
      own: String,
      val_tmp: String,
    },
    ListAssoc {
      lhs: String,
      own: String,
      idx_tmp: String,
      val_tmp: String,
    },
    PrimMapAssoc {
      lhs: String,
      own: String,
      kv_tmps: Vec<(String, String)>,
    },
    GenMapAssoc {
      lhs: String,
      own: String,
      kv_tmps: Vec<String>,
    },
    PrimMapDissoc {
      lhs: String,
      own: String,
      k_tmps: Vec<String>,
    },
    GenMapDissoc {
      lhs: String,
      own: String,
      k_tmps: Vec<String>,
    },
    PrimMapMerge {
      lhs: String,
      own: String,
      m_tmps: Vec<String>,
    },
    GenMapMerge {
      lhs: String,
      own: String,
      m_tmps: Vec<String>,
    },
    PrimSetInclude {
      lhs: String,
      own: String,
      x_tmps: Vec<String>,
    },
    GenSetInclude {
      lhs: String,
      own: String,
      x_tmps: Vec<String>,
    },
    PrimSetExclude {
      lhs: String,
      own: String,
      x_tmps: Vec<String>,
    },
    GenSetExclude {
      lhs: String,
      own: String,
      x_tmps: Vec<String>,
    },
  }

  let pad = " ".repeat(indent);
  let mut plans = Vec::with_capacity(fixed_params.len());

  // Phase 1: evaluate all next-iteration operands into `const` temporaries before mutating any container.
  for (idx, (lhs_name, _)) in fixed_params.iter().enumerate() {
    let arg_opt = args.get(idx);
    if let Some(slot) = slots.get(idx).and_then(Option::as_ref) {
      if let Some(arg) = arg_opt {
        if is_local_param(arg, &slot.param) {
          plans.push(PlannedSlot::Noop);
          continue;
        }
        if let Some(op) = match_linear_update(arg, &slot.param, slot.kind) {
          match op {
            LinearUpdateOp::ListAppend(v) => {
              let v_js = emit_expr(v, ctx);
              let v_tmp = ctx.fresh_tmp("lv");
              let _ = writeln!(out, "{pad}const {v_tmp} = {v_js};");
              plans.push(PlannedSlot::ListAppend {
                lhs: lhs_name.clone(),
                own: slot.own_flag_ident.clone(),
                val_tmp: v_tmp,
              });
            }
            LinearUpdateOp::ListAssoc(iv) => {
              let idx_js = emit_expr(&iv[0], ctx);
              let val_js = emit_expr(&iv[1], ctx);
              let idx_tmp = ctx.fresh_tmp("li");
              let val_tmp = ctx.fresh_tmp("lv");
              let _ = writeln!(out, "{pad}const {idx_tmp} = {idx_js};");
              let _ = writeln!(out, "{pad}const {val_tmp} = {val_js};");
              plans.push(PlannedSlot::ListAssoc {
                lhs: lhs_name.clone(),
                own: slot.own_flag_ident.clone(),
                idx_tmp,
                val_tmp,
              });
            }
            LinearUpdateOp::PrimMapAssoc(kvs) => {
              let mut kv_tmps = Vec::with_capacity(kvs.len() / 2);
              for kv in kvs.as_chunks::<2>().0 {
                let k_js = emit_expr(&kv[0], ctx);
                let v_js = emit_expr(&kv[1], ctx);
                let k_tmp = ctx.fresh_tmp("mk");
                let v_tmp = ctx.fresh_tmp("mv");
                let _ = writeln!(out, "{pad}const {k_tmp} = {k_js};");
                let _ = writeln!(out, "{pad}const {v_tmp} = {v_js};");
                kv_tmps.push((k_tmp, v_tmp));
              }
              plans.push(PlannedSlot::PrimMapAssoc {
                lhs: lhs_name.clone(),
                own: slot.own_flag_ident.clone(),
                kv_tmps,
              });
            }
            LinearUpdateOp::GenMapAssoc(kvs) => {
              let mut kv_tmps = Vec::with_capacity(kvs.len());
              for e in kvs {
                let e_js = emit_expr(e, ctx);
                let tmp = ctx.fresh_tmp("ma");
                let _ = writeln!(out, "{pad}const {tmp} = {e_js};");
                kv_tmps.push(tmp);
              }
              plans.push(PlannedSlot::GenMapAssoc {
                lhs: lhs_name.clone(),
                own: slot.own_flag_ident.clone(),
                kv_tmps,
              });
            }
            LinearUpdateOp::PrimMapDissoc(ks) => {
              let mut k_tmps = Vec::with_capacity(ks.len());
              for k in ks {
                let k_js = emit_expr(k, ctx);
                let tmp = ctx.fresh_tmp("md");
                let _ = writeln!(out, "{pad}const {tmp} = {k_js};");
                k_tmps.push(tmp);
              }
              plans.push(PlannedSlot::PrimMapDissoc {
                lhs: lhs_name.clone(),
                own: slot.own_flag_ident.clone(),
                k_tmps,
              });
            }
            LinearUpdateOp::GenMapDissoc(ks) => {
              let mut k_tmps = Vec::with_capacity(ks.len());
              for k in ks {
                let k_js = emit_expr(k, ctx);
                let tmp = ctx.fresh_tmp("md");
                let _ = writeln!(out, "{pad}const {tmp} = {k_js};");
                k_tmps.push(tmp);
              }
              plans.push(PlannedSlot::GenMapDissoc {
                lhs: lhs_name.clone(),
                own: slot.own_flag_ident.clone(),
                k_tmps,
              });
            }
            LinearUpdateOp::PrimMapMerge(ms) => {
              let mut m_tmps = Vec::with_capacity(ms.len());
              for m in ms {
                let m_js = emit_expr(m, ctx);
                let tmp = ctx.fresh_tmp("mm");
                let _ = writeln!(out, "{pad}const {tmp} = {m_js};");
                m_tmps.push(tmp);
              }
              plans.push(PlannedSlot::PrimMapMerge {
                lhs: lhs_name.clone(),
                own: slot.own_flag_ident.clone(),
                m_tmps,
              });
            }
            LinearUpdateOp::GenMapMerge(ms) => {
              let mut m_tmps = Vec::with_capacity(ms.len());
              for m in ms {
                let m_js = emit_expr(m, ctx);
                let tmp = ctx.fresh_tmp("mm");
                let _ = writeln!(out, "{pad}const {tmp} = {m_js};");
                m_tmps.push(tmp);
              }
              plans.push(PlannedSlot::GenMapMerge {
                lhs: lhs_name.clone(),
                own: slot.own_flag_ident.clone(),
                m_tmps,
              });
            }
            LinearUpdateOp::PrimSetInclude(xs) => {
              let mut x_tmps = Vec::with_capacity(xs.len());
              for x in xs {
                let x_js = emit_expr(x, ctx);
                let tmp = ctx.fresh_tmp("si");
                let _ = writeln!(out, "{pad}const {tmp} = {x_js};");
                x_tmps.push(tmp);
              }
              plans.push(PlannedSlot::PrimSetInclude {
                lhs: lhs_name.clone(),
                own: slot.own_flag_ident.clone(),
                x_tmps,
              });
            }
            LinearUpdateOp::GenSetInclude(xs) => {
              let mut x_tmps = Vec::with_capacity(xs.len());
              for x in xs {
                let x_js = emit_expr(x, ctx);
                let tmp = ctx.fresh_tmp("si");
                let _ = writeln!(out, "{pad}const {tmp} = {x_js};");
                x_tmps.push(tmp);
              }
              plans.push(PlannedSlot::GenSetInclude {
                lhs: lhs_name.clone(),
                own: slot.own_flag_ident.clone(),
                x_tmps,
              });
            }
            LinearUpdateOp::PrimSetExclude(xs) => {
              let mut x_tmps = Vec::with_capacity(xs.len());
              for x in xs {
                let x_js = emit_expr(x, ctx);
                let tmp = ctx.fresh_tmp("se");
                let _ = writeln!(out, "{pad}const {tmp} = {x_js};");
                x_tmps.push(tmp);
              }
              plans.push(PlannedSlot::PrimSetExclude {
                lhs: lhs_name.clone(),
                own: slot.own_flag_ident.clone(),
                x_tmps,
              });
            }
            LinearUpdateOp::GenSetExclude(xs) => {
              let mut x_tmps = Vec::with_capacity(xs.len());
              for x in xs {
                let x_js = emit_expr(x, ctx);
                let tmp = ctx.fresh_tmp("se");
                let _ = writeln!(out, "{pad}const {tmp} = {x_js};");
                x_tmps.push(tmp);
              }
              plans.push(PlannedSlot::GenSetExclude {
                lhs: lhs_name.clone(),
                own: slot.own_flag_ident.clone(),
                x_tmps,
              });
            }
          }
          continue;
        }
      }
      let rhs_js = arg_opt.map_or_else(|| "$none".to_owned(), |a| emit_expr(a, ctx));
      let tmp = ctx.fresh_tmp("rn");
      let _ = writeln!(out, "{pad}const {tmp} = {rhs_js};");
      plans.push(PlannedSlot::Assign {
        lhs: lhs_name.clone(),
        tmp,
        reset_own: Some(slot.own_flag_ident.clone()),
      });
    } else {
      let rhs_js = arg_opt.map_or_else(|| "$none".to_owned(), |a| emit_expr(a, ctx));
      if rhs_js == *lhs_name {
        plans.push(PlannedSlot::Noop);
      } else {
        let tmp = ctx.fresh_tmp("rn");
        let _ = writeln!(out, "{pad}const {tmp} = {rhs_js};");
        plans.push(PlannedSlot::Assign {
          lhs: lhs_name.clone(),
          tmp,
          reset_own: None,
        });
      }
    }
  }

  // Phase 2: apply assignments and COW mutations.
  for plan in plans {
    match plan {
      PlannedSlot::Noop => {}
      PlannedSlot::Assign { lhs, tmp, reset_own } => {
        let _ = writeln!(out, "{pad}{lhs} = {tmp};");
        if let Some(own) = reset_own {
          let _ = writeln!(out, "{pad}{own} = false;");
        }
      }
      PlannedSlot::ListAppend { lhs, own, val_tmp } => {
        let _ = writeln!(out, "{pad}if (!{own}) {{ {lhs} = {lhs}.slice(); {own} = true; }}");
        let _ = writeln!(out, "{pad}{lhs}.push({val_tmp});");
      }
      PlannedSlot::ListAssoc {
        lhs,
        own,
        idx_tmp,
        val_tmp,
      } => {
        let _ = writeln!(out, "{pad}{lhs} = $listAssocCow({lhs}, {own}, {idx_tmp}, {val_tmp});");
        let _ = writeln!(out, "{pad}{own} = true;");
      }
      PlannedSlot::PrimMapAssoc { lhs, own, kv_tmps } => {
        let _ = writeln!(out, "{pad}if (!{own}) {{ {lhs} = new Map({lhs}); {own} = true; }}");
        for (k, v) in kv_tmps {
          let _ = writeln!(out, "{pad}{lhs}.set({k}, {v});");
        }
      }
      PlannedSlot::GenMapAssoc { lhs, own, kv_tmps } => {
        let _ = writeln!(out, "{pad}{lhs} = $mapAssocCow({lhs}, {own}, {});", kv_tmps.join(", "));
        let _ = writeln!(out, "{pad}{own} = true;");
      }
      PlannedSlot::PrimMapDissoc { lhs, own, k_tmps } => {
        let _ = writeln!(out, "{pad}if (!{own}) {{ {lhs} = new Map({lhs}); {own} = true; }}");
        for k in k_tmps {
          let _ = writeln!(out, "{pad}{lhs}.delete({k});");
        }
      }
      PlannedSlot::GenMapDissoc { lhs, own, k_tmps } => {
        let _ = writeln!(out, "{pad}{lhs} = $mapDissocCow({lhs}, {own}, {});", k_tmps.join(", "));
        let _ = writeln!(out, "{pad}{own} = true;");
      }
      PlannedSlot::PrimMapMerge { lhs, own, m_tmps } => {
        let _ = writeln!(out, "{pad}{lhs} = $mapMergePrimCow({lhs}, {own}, {});", m_tmps.join(", "));
        let _ = writeln!(out, "{pad}{own} = true;");
      }
      PlannedSlot::GenMapMerge { lhs, own, m_tmps } => {
        let _ = writeln!(out, "{pad}{lhs} = $mapMergeCow({lhs}, {own}, {});", m_tmps.join(", "));
        let _ = writeln!(out, "{pad}{own} = true;");
      }
      PlannedSlot::PrimSetInclude { lhs, own, x_tmps } => {
        let _ = writeln!(out, "{pad}if (!{own}) {{ {lhs} = new Set({lhs}); {own} = true; }}");
        for x in x_tmps {
          let _ = writeln!(out, "{pad}{lhs}.add({x});");
        }
      }
      PlannedSlot::GenSetInclude { lhs, own, x_tmps } => {
        let _ = writeln!(out, "{pad}{lhs} = $setIncludeCow({lhs}, {own}, {});", x_tmps.join(", "));
        let _ = writeln!(out, "{pad}{own} = true;");
      }
      PlannedSlot::PrimSetExclude { lhs, own, x_tmps } => {
        let _ = writeln!(out, "{pad}if (!{own}) {{ {lhs} = new Set({lhs}); {own} = true; }}");
        for x in x_tmps {
          let _ = writeln!(out, "{pad}{lhs}.delete({x});");
        }
      }
      PlannedSlot::GenSetExclude { lhs, own, x_tmps } => {
        let _ = writeln!(out, "{pad}{lhs} = $setExcludeCow({lhs}, {own}, {});", x_tmps.join(", "));
        let _ = writeln!(out, "{pad}{own} = true;");
      }
    }
  }
  let _ = writeln!(out, "{pad}continue;");
}
