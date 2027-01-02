//! Copy-on-write (COW) linear accumulator specialization for tail-recursive `loop` / `defn` in JS.
//!
//! When a `List`, `Map`, or `Set` parameter of a tail-recursive function never escapes on any
//! path that reaches `recur` (i.e. it is only queried via non-aliasing reads and updated in its
//! own `recur` slot), we track a boolean ownership flag `let $own = false;`. On the first update
//! when `!$own`, the container is shallow-cloned once and `$own` becomes `true`; all subsequent
//! loop iterations mutate the privately owned container in O(1), preserving 100% functional
//! immutability for external callers while eliminating O(N^2) copying.

use std::fmt::Write as _;

use calcit_core::calcit::{CALCIT_INTERNAL_NS, CORE_NS, CalcitProc, CalcitTypeAnnotation};
use calcit_core::typed_ir::{TypedExpr, TypedExprKind, TypedFn, TypedMatchArm, TypedMatchPattern, TypedParam};

use super::EmitContext;
use super::defs::{expr_has_recur, exprs_mutate_local};
use super::expr::{StmtTarget, emit_expr, emit_inline_loop_stmt, emit_leaf_to_target, expr_int_abs_bound, extract_inline_loop_call};
use super::mangle::mangle_local;
use super::nominal::{is_primitive_js_key_type, is_primitive_map_key};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LinearCollKind {
  List,
  PrimMap,
  GenMap,
  PrimSet,
  GenSet,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CowCompanionInfo {
  pub(super) param_idx: usize,
  pub(super) kind: LinearCollKind,
}

#[derive(Clone)]
pub(super) struct LinearParamSlot {
  pub(super) param: TypedParam,
  pub(super) kind: LinearCollKind,
  pub(super) own_flag_ident: String,
}

enum ListStepOp<'a> {
  Append(&'a TypedExpr),
  Assoc(&'a [TypedExpr]),
}

impl<'a> ListStepOp<'a> {
  fn operands(&self) -> &'a [TypedExpr] {
    match self {
      Self::Append(v) => std::slice::from_ref(v),
      Self::Assoc(xs) => xs,
    }
  }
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

pub(super) fn expr_mentions_local(expr: &TypedExpr, param: &TypedParam) -> bool {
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
  let method = method.trim_start_matches('.').trim_start_matches(':');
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
      | "get-or"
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
    | TypedExprKind::CallDynamic { .. } => false,
    TypedExprKind::CallMethod { receiver, method, args } => {
      if is_local_param(receiver, param) {
        is_non_escaping_read_method(method.as_ref()) && args.iter().all(|a| expr_non_escaping(a, param))
      } else {
        expr_non_escaping(receiver, param) && args.iter().all(|a| expr_non_escaping(a, param))
      }
    }
    TypedExprKind::TraitCall {
      trait_ref,
      receiver,
      method,
      args,
      ..
    } => {
      if expr_mentions_local(trait_ref, param) {
        false
      } else if is_local_param(receiver, param) {
        is_non_escaping_read_method(method.ref_str()) && args.iter().all(|a| expr_non_escaping(a, param))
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
      } else if (callee_ns.as_ref() == CORE_NS || callee_ns.as_ref() == CALCIT_INTERNAL_NS)
        && args.first().is_some_and(|first| is_local_param(first, param))
      {
        let is_read = matches!(
          (callee_def.as_ref(), args.len()),
          (
            "nth" | "&seq-list-nth" | "get" | "buffer:get" | "includes?" | "contains?" | "contains-index?" | "index-of",
            2
          ) | ("first" | "last" | "count" | "len" | "empty?", 1)
            | ("list:get-or" | "map:get-or" | "buffer:get-or", 3)
        );
        is_read && args[1..].iter().all(|a| expr_non_escaping(a, param))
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

fn extract_method_or_trait_call<'a>(expr: &'a TypedExpr, param: &TypedParam) -> Option<(&'a TypedExpr, &'a str, &'a [TypedExpr])> {
  match &expr.kind {
    TypedExprKind::CallMethod { receiver, method, args } => Some((
      receiver,
      method.as_ref().trim_start_matches('.').trim_start_matches(':'),
      args.as_slice(),
    )),
    TypedExprKind::TraitCall {
      trait_ref,
      receiver,
      method,
      args,
      ..
    } if !expr_mentions_local(trait_ref, param) => Some((
      receiver,
      method.ref_str().trim_start_matches('.').trim_start_matches(':'),
      args.as_slice(),
    )),
    _ => None,
  }
}

fn extract_list_update_step<'a>(expr: &'a TypedExpr, param: &TypedParam) -> Option<(&'a TypedExpr, ListStepOp<'a>)> {
  if let Some((receiver, method, args)) = extract_method_or_trait_call(expr, param) {
    return match (method, args) {
      ("append", [v]) => Some((receiver, ListStepOp::Append(v))),
      ("assoc", [_, _]) => Some((receiver, ListStepOp::Assoc(args))),
      _ => None,
    };
  }
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeListAppend,
      args,
    } if args.len() == 2 => Some((&args[0], ListStepOp::Append(&args[1]))),
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeListAssoc,
      args,
    } if args.len() == 3 => Some((&args[0], ListStepOp::Assoc(&args[1..]))),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS
      && callee_def.as_ref() == "assoc"
      && args.len() == 3
      && classify_coll_type(&args[0].ty) == Some(LinearCollKind::List) =>
    {
      Some((&args[0], ListStepOp::Assoc(&args[1..])))
    }
    _ => None,
  }
}

fn match_chained_list_updates<'a>(expr: &'a TypedExpr, param: &TypedParam) -> Option<Vec<ListStepOp<'a>>> {
  let mut rev_steps = Vec::new();
  let mut cur = expr;
  while let Some((receiver, step)) = extract_list_update_step(cur, param) {
    rev_steps.push(step);
    cur = receiver;
    if is_local_param(cur, param) {
      rev_steps.reverse();
      return Some(rev_steps);
    }
  }
  None
}

pub(super) fn match_linear_update<'a>(expr: &'a TypedExpr, param: &TypedParam, kind: LinearCollKind) -> Option<LinearUpdateOp<'a>> {
  if let Some((receiver, method, args)) = extract_method_or_trait_call(expr, param)
    && is_local_param(receiver, param)
  {
    match (method, kind) {
      ("append", LinearCollKind::List) if args.len() == 1 => {
        return Some(LinearUpdateOp::ListAppend(&args[0]));
      }
      ("assoc", LinearCollKind::List) if args.len() == 2 => {
        return Some(LinearUpdateOp::ListAssoc(args));
      }
      ("assoc", LinearCollKind::PrimMap | LinearCollKind::GenMap) if args.len() >= 2 && args.len().is_multiple_of(2) => {
        let all_prim = args.as_chunks::<2>().0.iter().all(|kv| is_primitive_map_key(receiver, &kv[0]));
        return Some(if all_prim {
          LinearUpdateOp::PrimMapAssoc(args)
        } else {
          LinearUpdateOp::GenMapAssoc(args)
        });
      }
      ("dissoc", LinearCollKind::PrimMap | LinearCollKind::GenMap) if !args.is_empty() => {
        let all_prim = args.iter().all(|k| is_primitive_map_key(receiver, k));
        return Some(if all_prim {
          LinearUpdateOp::PrimMapDissoc(args)
        } else {
          LinearUpdateOp::GenMapDissoc(args)
        });
      }
      ("merge", LinearCollKind::PrimMap | LinearCollKind::GenMap) if !args.is_empty() => {
        let all_prim =
          kind == LinearCollKind::PrimMap && args.iter().all(|m| classify_coll_type(&m.ty) == Some(LinearCollKind::PrimMap));
        return Some(if all_prim {
          LinearUpdateOp::PrimMapMerge(args)
        } else {
          LinearUpdateOp::GenMapMerge(args)
        });
      }
      ("include", LinearCollKind::PrimSet | LinearCollKind::GenSet) if !args.is_empty() => {
        let all_prim = kind == LinearCollKind::PrimSet || args.iter().all(|x| is_primitive_js_key_type(&x.ty));
        return Some(if all_prim {
          LinearUpdateOp::PrimSetInclude(args)
        } else {
          LinearUpdateOp::GenSetInclude(args)
        });
      }
      ("exclude", LinearCollKind::PrimSet | LinearCollKind::GenSet) if !args.is_empty() => {
        let all_prim = kind == LinearCollKind::PrimSet || args.iter().all(|x| is_primitive_js_key_type(&x.ty));
        return Some(if all_prim {
          LinearUpdateOp::PrimSetExclude(args)
        } else {
          LinearUpdateOp::GenSetExclude(args)
        });
      }
      _ => {}
    }
  }
  match (&expr.kind, kind) {
    (
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeListAppend,
        args,
      },
      LinearCollKind::List,
    ) if args.len() == 2 && is_local_param(&args[0], param) => Some(LinearUpdateOp::ListAppend(&args[1])),
    (
      TypedExprKind::CallProc {
        proc: CalcitProc::NativeListAssoc,
        args,
      },
      LinearCollKind::List,
    ) if args.len() == 3 && is_local_param(&args[0], param) => Some(LinearUpdateOp::ListAssoc(&args[1..])),
    (
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      },
      LinearCollKind::List,
    ) if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "assoc" && args.len() == 3 && is_local_param(&args[0], param) => {
      Some(LinearUpdateOp::ListAssoc(&args[1..]))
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

fn body_exits_with_local(body: &[TypedExpr], param: &TypedParam) -> bool {
  let Some(last) = body.last() else {
    return false;
  };
  expr_exits_with_local(last, param)
}

fn expr_exits_with_local(expr: &TypedExpr, param: &TypedParam) -> bool {
  match &expr.kind {
    TypedExprKind::Recur(_) => true,
    TypedExprKind::Local { .. } => is_local_param(expr, param),
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => expr_exits_with_local(then_branch, param) && expr_exits_with_local(else_branch, param),
    TypedExprKind::Do(items) => body_exits_with_local(items, param),
    TypedExprKind::Let { binding, body, .. } => !is_same_param(binding, param) && body_exits_with_local(body, param),
    TypedExprKind::Match { arms, .. } => {
      !arms.is_empty()
        && arms
          .iter()
          .all(|arm| !arm_shadows_param(arm, param) && expr_exits_with_local(&arm.body, param))
    }
    _ => false,
  }
}

fn body_exits_with_linear_slot(body: &[TypedExpr], param: &TypedParam, kind: LinearCollKind) -> bool {
  let Some(last) = body.last() else {
    return false;
  };
  expr_exits_with_linear_slot(last, param, kind)
}

fn expr_exits_with_linear_slot(expr: &TypedExpr, param: &TypedParam, kind: LinearCollKind) -> bool {
  match &expr.kind {
    TypedExprKind::Recur(_) => true,
    TypedExprKind::Local { .. } => is_local_param(expr, param),
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => expr_exits_with_linear_slot(then_branch, param, kind) && expr_exits_with_linear_slot(else_branch, param, kind),
    TypedExprKind::Do(items) => body_exits_with_linear_slot(items, param, kind),
    TypedExprKind::Let { binding, body, .. } => !is_same_param(binding, param) && body_exits_with_linear_slot(body, param, kind),
    TypedExprKind::Match { arms, .. } => {
      !arms.is_empty()
        && arms
          .iter()
          .all(|arm| !arm_shadows_param(arm, param) && expr_exits_with_linear_slot(&arm.body, param, kind))
    }
    _ => {
      kind == LinearCollKind::List
        && match_chained_list_assoc(expr, param).is_some_and(|steps| {
          steps
            .iter()
            .all(|(i, v)| !expr_mentions_local(i, param) && !expr_mentions_local(v, param))
        })
    }
  }
}

pub(super) type CowCompanionCallMatch<'a> = (&'a std::sync::Arc<str>, &'a std::sync::Arc<str>, &'a [TypedExpr], usize);

pub(super) fn match_cow_companion_call<'a>(
  expr: &'a TypedExpr,
  param: &TypedParam,
  kind: LinearCollKind,
  current_ns: &std::sync::Arc<str>,
  companions: &std::collections::HashMap<(std::sync::Arc<str>, std::sync::Arc<str>), CowCompanionInfo>,
) -> Option<CowCompanionCallMatch<'a>> {
  let TypedExprKind::CallDirect {
    callee_ns,
    callee_def,
    args,
  } = &expr.kind
  else {
    return None;
  };
  if callee_ns != current_ns {
    return None;
  }
  let info = companions.get(&(callee_ns.clone(), callee_def.clone()))?;
  if info.kind != kind || info.param_idx >= args.len() {
    return None;
  }
  if !is_local_param(&args[info.param_idx], param) {
    return None;
  }
  for (i, a) in args.iter().enumerate() {
    if i != info.param_idx && !expr_non_escaping(a, param) {
      return None;
    }
  }
  Some((callee_ns, callee_def, args, info.param_idx))
}

pub(super) fn match_single_list_assoc_on_param<'a>(expr: &'a TypedExpr, param: &TypedParam) -> Option<(&'a TypedExpr, &'a TypedExpr)> {
  let (recv, idx, val) = extract_list_assoc_step(expr, param)?;
  if is_local_param(recv, param) && expr_non_escaping(idx, param) && expr_non_escaping(val, param) {
    Some((idx, val))
  } else {
    None
  }
}

/// Detect when `expr` is an inline linear COW loop that linearly consumes `outer_param`
/// into one of its own linear COW slots and returns that slot on every exit path.
/// Returns the inner loop's parameter index receiving `outer_param`.
pub(super) fn match_linear_inner_loop_handoff(expr: &TypedExpr, outer_param: &TypedParam, kind: LinearCollKind) -> Option<usize> {
  let empty_ns = std::sync::Arc::from("");
  let empty_comp = std::collections::HashMap::new();
  match_linear_inner_loop_handoff_with_ctx(expr, outer_param, kind, &empty_ns, &empty_comp)
}

pub(super) fn match_linear_inner_loop_handoff_with_ctx(
  expr: &TypedExpr,
  outer_param: &TypedParam,
  kind: LinearCollKind,
  current_ns: &std::sync::Arc<str>,
  companions: &std::collections::HashMap<(std::sync::Arc<str>, std::sync::Arc<str>), CowCompanionInfo>,
) -> Option<usize> {
  let (inner_fn, args) = extract_inline_loop_call(expr)?;
  let TypedExprKind::CallDynamic { callee, .. } = &expr.kind else {
    return None;
  };
  if expr_mentions_local(callee, outer_param) {
    return None;
  }
  let mut matched_idx: Option<usize> = None;
  for (idx, arg) in args.iter().enumerate() {
    if is_local_param(arg, outer_param) {
      if matched_idx.is_some() {
        return None;
      }
      matched_idx = Some(idx);
    } else if !expr_non_escaping(arg, outer_param) {
      return None;
    }
  }
  let inner_idx = matched_idx?;
  let inner_param = inner_fn.params.get(inner_idx)?;
  if inner_param.sym.as_ref() == "_" || classify_coll_type(&inner_param.ty) != Some(kind) {
    return None;
  }
  if exprs_mutate_local(&inner_fn.body, inner_param) {
    return None;
  }
  if !body_exits_with_linear_slot(&inner_fn.body, inner_param, kind) {
    return None;
  }
  let mut inner_saw_update = false;
  if body_preserves_linear_param(
    &inner_fn.body,
    inner_param,
    inner_idx,
    kind,
    current_ns,
    companions,
    &mut inner_saw_update,
  ) && inner_saw_update
  {
    Some(inner_idx)
  } else {
    None
  }
}

fn slot_arg_preserves_linear_param(
  slot_arg: &TypedExpr,
  param: &TypedParam,
  kind: LinearCollKind,
  current_ns: &std::sync::Arc<str>,
  companions: &std::collections::HashMap<(std::sync::Arc<str>, std::sync::Arc<str>), CowCompanionInfo>,
  saw_update: &mut bool,
) -> bool {
  if is_local_param(slot_arg, param) {
    return true;
  }
  if match_linear_inner_loop_handoff_with_ctx(slot_arg, param, kind, current_ns, companions).is_some() {
    *saw_update = true;
    return true;
  }
  if match_cow_companion_call(slot_arg, param, kind, current_ns, companions).is_some() {
    *saw_update = true;
    return true;
  }
  if kind == LinearCollKind::List
    && let Some(steps) = match_chained_list_updates(slot_arg, param)
  {
    if steps.iter().all(|s| s.operands().iter().all(|a| expr_non_escaping(a, param))) {
      *saw_update = true;
      return true;
    }
    return false;
  }
  if let Some(op) = match_linear_update(slot_arg, param, kind) {
    if op.operands().iter().all(|a| expr_non_escaping(a, param)) {
      *saw_update = true;
      return true;
    }
    return false;
  }
  if let TypedExprKind::If {
    cond,
    then_branch,
    else_branch,
  } = &slot_arg.kind
  {
    return expr_non_escaping(cond, param)
      && slot_arg_preserves_linear_param(then_branch, param, kind, current_ns, companions, saw_update)
      && slot_arg_preserves_linear_param(else_branch, param, kind, current_ns, companions, saw_update);
  }
  expr_non_escaping(slot_arg, param)
}

fn body_preserves_linear_param(
  body: &[TypedExpr],
  param: &TypedParam,
  param_idx: usize,
  kind: LinearCollKind,
  current_ns: &std::sync::Arc<str>,
  companions: &std::collections::HashMap<(std::sync::Arc<str>, std::sync::Arc<str>), CowCompanionInfo>,
  saw_update: &mut bool,
) -> bool {
  let Some((last, prefix)) = body.split_last() else {
    return true;
  };
  prefix.iter().all(|e| expr_non_escaping(e, param))
    && tail_preserves_linear_param(last, param, param_idx, kind, current_ns, companions, saw_update)
}

fn tail_preserves_linear_param(
  expr: &TypedExpr,
  param: &TypedParam,
  param_idx: usize,
  kind: LinearCollKind,
  current_ns: &std::sync::Arc<str>,
  companions: &std::collections::HashMap<(std::sync::Arc<str>, std::sync::Arc<str>), CowCompanionInfo>,
  saw_update: &mut bool,
) -> bool {
  match &expr.kind {
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_non_escaping(cond, param)
        && tail_preserves_linear_param(then_branch, param, param_idx, kind, current_ns, companions, saw_update)
        && tail_preserves_linear_param(else_branch, param, param_idx, kind, current_ns, companions, saw_update)
    }
    TypedExprKind::Do(items) => body_preserves_linear_param(items, param, param_idx, kind, current_ns, companions, saw_update),
    TypedExprKind::Let { binding, init, body } => {
      let linear_let_step = match_linear_inner_loop_handoff_with_ctx(init, param, kind, current_ns, companions).is_some()
        || match_cow_companion_call(init, param, kind, current_ns, companions).is_some()
        || (kind == LinearCollKind::List && match_single_list_assoc_on_param(init, param).is_some());
      if binding.sym.as_ref() != "_"
        && !exprs_mutate_local(body, binding)
        && linear_let_step
        && (is_same_param(binding, param) || !body.iter().any(|e| expr_mentions_local(e, param)))
      {
        *saw_update = true;
        return body_preserves_linear_param(body, binding, param_idx, kind, current_ns, companions, saw_update);
      }
      expr_non_escaping(init, param)
        && (is_same_param(binding, param)
          || body_preserves_linear_param(body, param, param_idx, kind, current_ns, companions, saw_update))
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      expr_non_escaping(scrutinee, param)
        && arms.iter().all(|arm| {
          arm_shadows_param(arm, param)
            || tail_preserves_linear_param(&arm.body, param, param_idx, kind, current_ns, companions, saw_update)
        })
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
      let is_handoff = match_linear_inner_loop_handoff_with_ctx(slot_arg, param, kind, current_ns, companions).is_some()
        || match_cow_companion_call(slot_arg, param, kind, current_ns, companions).is_some();
      if is_handoff && args[param_idx + 1..].iter().any(|a| expr_mentions_local(a, param)) {
        return false;
      }
      slot_arg_preserves_linear_param(slot_arg, param, kind, current_ns, companions, saw_update)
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
    if body_preserves_linear_param(
      &typed_fn.body,
      param,
      param_idx,
      kind,
      &ctx.current_ns,
      &ctx.cow_companions,
      &mut saw_update,
    ) && saw_update
    {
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

/// Checks whether `expr` linearly transforms `target_param` of kind `kind` through a chain of
/// inline linear loops and returns the resulting linear container on every exit path.
fn expr_is_linear_transform_chain(
  expr: &TypedExpr,
  target_param: &TypedParam,
  kind: LinearCollKind,
  current_ns: &std::sync::Arc<str>,
  companions: &std::collections::HashMap<(std::sync::Arc<str>, std::sync::Arc<str>), CowCompanionInfo>,
  saw_loop: &mut bool,
) -> bool {
  if match_linear_inner_loop_handoff_with_ctx(expr, target_param, kind, current_ns, companions).is_some() {
    *saw_loop = true;
    return true;
  }
  if let TypedExprKind::Let { binding, init, body } = &expr.kind {
    let Some((last, prefix)) = body.split_last() else {
      return false;
    };
    if binding.sym.as_ref() != "_"
      && !exprs_mutate_local(body, binding)
      && match_linear_inner_loop_handoff_with_ctx(init, target_param, kind, current_ns, companions).is_some()
      && (is_same_param(binding, target_param) || !body.iter().any(|e| expr_mentions_local(e, target_param)))
    {
      *saw_loop = true;
      return prefix.iter().all(|e| expr_non_escaping(e, binding))
        && (is_local_param(last, binding) || expr_is_linear_transform_chain(last, binding, kind, current_ns, companions, saw_loop));
    }
    if expr_non_escaping(init, target_param) && !is_same_param(binding, target_param) {
      return prefix.iter().all(|e| expr_non_escaping(e, target_param))
        && expr_is_linear_transform_chain(last, target_param, kind, current_ns, companions, saw_loop);
    }
  }
  false
}

/// Whole-program fixed-point analysis of top-level pure functions that can emit a
/// `<js_name>$cow(<params>, $own_in)` companion preserving linear COW ownership across calls.
pub(super) fn analyze_cow_companions(
  program: &calcit_core::typed_ir::TypedProgram,
) -> std::collections::HashMap<(std::sync::Arc<str>, std::sync::Arc<str>), CowCompanionInfo> {
  use calcit_core::typed_ir::{TypedDefKind, TypedEffects, TypedExportKind};
  let mut companions = std::collections::HashMap::new();
  loop {
    let mut changed = false;
    for (ns, module) in &program.modules {
      if ns.as_ref() == CORE_NS {
        continue;
      }
      for (def_name, def) in &module.defs {
        let key = (ns.clone(), def_name.clone());
        if companions.contains_key(&key) || def.effects != TypedEffects::default() {
          continue;
        }
        let TypedDefKind::Function(tf) = &def.kind else {
          continue;
        };
        if !matches!(tf.export_kind, TypedExportKind::Normal)
          || tf.is_async
          || tf.rest_param.is_some()
          || super::defs::body_has_recur(&tf.body)
        {
          continue;
        }
        let Some(ret_kind) = classify_coll_type(&tf.return_ty) else {
          continue;
        };
        let Some((last, prefix)) = tf.body.split_last() else {
          continue;
        };
        let mut matched: Option<usize> = None;
        for (p_idx, p) in tf.params.iter().enumerate() {
          if p.sym.as_ref() == "_" || classify_coll_type(&p.ty) != Some(ret_kind) || exprs_mutate_local(&tf.body, p) {
            continue;
          }
          if !prefix.iter().all(|e| expr_non_escaping(e, p)) {
            continue;
          }
          let mut saw_loop = false;
          if expr_is_linear_transform_chain(last, p, ret_kind, ns, &companions, &mut saw_loop) && saw_loop {
            matched = Some(p_idx);
            break;
          }
        }
        if let Some(param_idx) = matched {
          companions.insert(key, CowCompanionInfo { param_idx, kind: ret_kind });
          changed = true;
        }
      }
    }
    if !changed {
      break;
    }
  }

  // Only emit `$cow` companions for functions that are actually called inside a `recur` loop
  // (either top-level `defn` recur or inline `loop` lambda recur) by another function in the
  // same module (avoiding wrapper indirection for uncalled roots).
  fn collect_same_module_direct_callees(
    expr: &TypedExpr,
    cur_ns: &std::sync::Arc<str>,
    in_recur_scope: bool,
    out: &mut std::collections::HashSet<(std::sync::Arc<str>, std::sync::Arc<str>)>,
  ) {
    match &expr.kind {
      TypedExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } => {
        if in_recur_scope && callee_ns == cur_ns {
          out.insert((callee_ns.clone(), callee_def.clone()));
        }
        for a in args {
          collect_same_module_direct_callees(a, cur_ns, in_recur_scope, out);
        }
      }
      TypedExprKind::Lambda(f) => {
        let next_recur = in_recur_scope || super::defs::body_has_recur(&f.body);
        for e in &f.body {
          collect_same_module_direct_callees(e, cur_ns, next_recur, out);
        }
      }
      TypedExprKind::Let { init, body, .. } => {
        collect_same_module_direct_callees(init, cur_ns, in_recur_scope, out);
        for e in body {
          collect_same_module_direct_callees(e, cur_ns, in_recur_scope, out);
        }
      }
      TypedExprKind::If {
        cond,
        then_branch,
        else_branch,
      } => {
        collect_same_module_direct_callees(cond, cur_ns, in_recur_scope, out);
        collect_same_module_direct_callees(then_branch, cur_ns, in_recur_scope, out);
        collect_same_module_direct_callees(else_branch, cur_ns, in_recur_scope, out);
      }
      TypedExprKind::Do(xs)
      | TypedExprKind::Recur(xs)
      | TypedExprKind::CallProc { args: xs, .. }
      | TypedExprKind::ListLiteral { elements: xs, .. }
      | TypedExprKind::TupleLiteral { elements: xs }
      | TypedExprKind::SetLiteral { elements: xs, .. }
      | TypedExprKind::EnumConstruct { payloads: xs, .. } => {
        for x in xs {
          collect_same_module_direct_callees(x, cur_ns, in_recur_scope, out);
        }
      }
      TypedExprKind::CallDynamic { callee, args } => {
        collect_same_module_direct_callees(callee, cur_ns, in_recur_scope, out);
        for a in args {
          collect_same_module_direct_callees(a, cur_ns, in_recur_scope, out);
        }
      }
      TypedExprKind::CallMethod { receiver, args, .. } => {
        collect_same_module_direct_callees(receiver, cur_ns, in_recur_scope, out);
        for a in args {
          collect_same_module_direct_callees(a, cur_ns, in_recur_scope, out);
        }
      }
      TypedExprKind::TraitCall {
        trait_ref, receiver, args, ..
      } => {
        collect_same_module_direct_callees(trait_ref, cur_ns, in_recur_scope, out);
        collect_same_module_direct_callees(receiver, cur_ns, in_recur_scope, out);
        for a in args {
          collect_same_module_direct_callees(a, cur_ns, in_recur_scope, out);
        }
      }
      TypedExprKind::StructConstruct { fields, .. } => {
        for (_, v) in fields {
          collect_same_module_direct_callees(v, cur_ns, in_recur_scope, out);
        }
      }
      TypedExprKind::StructFieldGet { target, .. }
      | TypedExprKind::TupleNth { tuple: target, .. }
      | TypedExprKind::DynBox { value: target, .. }
      | TypedExprKind::AnyBox { value: target, .. }
      | TypedExprKind::AnyDowncast { boxed: target, .. } => collect_same_module_direct_callees(target, cur_ns, in_recur_scope, out),
      TypedExprKind::StructFieldUpdate { target, updates } => {
        collect_same_module_direct_callees(target, cur_ns, in_recur_scope, out);
        for u in updates {
          collect_same_module_direct_callees(&u.value, cur_ns, in_recur_scope, out);
        }
      }
      TypedExprKind::Match { scrutinee, arms, .. } => {
        collect_same_module_direct_callees(scrutinee, cur_ns, in_recur_scope, out);
        for a in arms {
          collect_same_module_direct_callees(&a.body, cur_ns, in_recur_scope, out);
        }
      }
      TypedExprKind::MapLiteral { entries, .. } => {
        for (k, v) in entries {
          collect_same_module_direct_callees(k, cur_ns, in_recur_scope, out);
          collect_same_module_direct_callees(v, cur_ns, in_recur_scope, out);
        }
      }
      TypedExprKind::ResetRef { target, value } => {
        collect_same_module_direct_callees(target, cur_ns, in_recur_scope, out);
        collect_same_module_direct_callees(value, cur_ns, in_recur_scope, out);
      }
      _ => {}
    }
  }

  let mut called = std::collections::HashSet::new();
  for (ns, module) in &program.modules {
    for (def_name, def) in &module.defs {
      if let TypedDefKind::Function(tf) = &def.kind {
        let top_recur = super::defs::body_has_recur(&tf.body);
        for e in &tf.body {
          let mut local_calls = std::collections::HashSet::new();
          collect_same_module_direct_callees(e, ns, top_recur, &mut local_calls);
          for callee in local_calls {
            if callee.1 != *def_name {
              called.insert(callee);
            }
          }
        }
      }
    }
  }
  companions.retain(|k, _| called.contains(k));
  companions
}

pub(super) fn emit_own_flag_decls(slots: &[Option<LinearParamSlot>], indent: usize, ctx: &mut EmitContext<'_>, out: &mut String) {
  emit_own_flag_decls_with_inits(slots, None, &[], indent, ctx, out);
}

pub(super) fn emit_own_flag_decls_with_inits(
  slots: &[Option<LinearParamSlot>],
  handoff: Option<(usize, &str)>,
  slot_inits: &[Option<&str>],
  indent: usize,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  let pad = " ".repeat(indent);
  for (idx, slot_opt) in slots.iter().enumerate() {
    if let Some(slot) = slot_opt {
      ctx.record_opt(super::JsOptFlag::LinearCowLoop);
      let init_expr = match handoff {
        Some((h_idx, outer_own)) if h_idx == idx => outer_own,
        _ => slot_inits.get(idx).and_then(|o| *o).unwrap_or("false"),
      };
      if init_expr == "true" {
        ctx.record_opt(super::JsOptFlag::FreshContainerOwnInit);
      }
      let _ = writeln!(out, "{pad}let {} = {init_expr};", slot.own_flag_ident);
    }
  }
}

/// Returns `true` if `expr` unconditionally evaluates to a freshly allocated unaliased
/// container (`List`, `Map`, or `Set`), given the set of fresh-returning top-level functions
/// and fresh-initialized locals (whose ownership is not aliased elsewhere).
pub(super) fn is_fresh_container_expr(
  expr: &TypedExpr,
  fresh_fns: &std::collections::HashSet<(std::sync::Arc<str>, std::sync::Arc<str>)>,
  fresh_locals: &std::collections::HashSet<(std::sync::Arc<str>, u16)>,
) -> bool {
  match &expr.kind {
    TypedExprKind::ListLiteral { .. } | TypedExprKind::MapLiteral { .. } | TypedExprKind::SetLiteral { .. } => true,
    TypedExprKind::Local { sym, idx } => fresh_locals.contains(&(sym.clone(), *idx)),
    TypedExprKind::CallDirect { callee_ns, callee_def, .. } => fresh_fns.contains(&(callee_ns.clone(), callee_def.clone())),
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => is_fresh_container_expr(then_branch, fresh_fns, fresh_locals) && is_fresh_container_expr(else_branch, fresh_fns, fresh_locals),
    TypedExprKind::Do(items) => items.last().is_some_and(|e| is_fresh_container_expr(e, fresh_fns, fresh_locals)),
    TypedExprKind::Let { binding, init, body } => {
      let mut next_locals = fresh_locals.clone();
      let key = (binding.sym.clone(), binding.idx);
      if binding.sym.as_ref() != "_" && !exprs_mutate_local(body, binding) && is_fresh_container_expr(init, fresh_fns, fresh_locals) {
        next_locals.insert(key);
      } else {
        next_locals.remove(&key);
      }
      body.last().is_some_and(|e| is_fresh_container_expr(e, fresh_fns, &next_locals))
    }
    _ => {
      if let Some((inner_fn, args)) = extract_inline_loop_call(expr)
        && let Some(last) = inner_fn.body.last()
      {
        for (idx, param) in inner_fn.params.iter().enumerate() {
          if classify_coll_type(&param.ty).is_some()
            && args.get(idx).is_some_and(|a| is_fresh_container_expr(a, fresh_fns, fresh_locals))
            && expr_exits_with_local(last, param)
          {
            return true;
          }
        }
      }
      false
    }
  }
}

/// Whole-program fixed-point analysis of top-level functions that unconditionally return
/// a freshly allocated unaliased container (`List`, `Map`, or `Set`).
pub(super) fn analyze_fresh_return_fns(
  program: &calcit_core::typed_ir::TypedProgram,
) -> std::collections::HashSet<(std::sync::Arc<str>, std::sync::Arc<str>)> {
  use calcit_core::typed_ir::{TypedDefKind, TypedExportKind};
  let mut fresh = std::collections::HashSet::new();
  let empty_locals = std::collections::HashSet::new();
  loop {
    let mut changed = false;
    for (ns, module) in &program.modules {
      for (def_name, def) in &module.defs {
        let key = (ns.clone(), def_name.clone());
        if fresh.contains(&key) {
          continue;
        }
        let TypedDefKind::Function(tf) = &def.kind else {
          continue;
        };
        if !matches!(tf.export_kind, TypedExportKind::Normal | TypedExportKind::WasmExport { .. })
          || tf.is_async
          || tf.rest_param.is_some()
          || classify_coll_type(&tf.return_ty).is_none()
        {
          continue;
        }
        if tf
          .body
          .last()
          .is_some_and(|tail| is_fresh_container_expr(tail, &fresh, &empty_locals))
        {
          fresh.insert(key);
          changed = true;
        }
      }
    }
    if !changed {
      break;
    }
  }
  fresh
}

enum PlannedListStep {
  Append(String),
  Assoc {
    idx_tmp: String,
    val_tmp: String,
    idx_proven_int: bool,
    unboxed: Option<super::UnboxedListKind>,
  },
}

enum PlannedSlot {
  Noop,
  Assign {
    lhs: String,
    tmp: String,
    reset_own: Option<String>,
  },
  CowCallAssign {
    lhs: String,
    own: String,
    val_tmp: String,
    own_tmp: String,
  },
  ListChain {
    lhs: String,
    own: String,
    steps: Vec<PlannedListStep>,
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
  If {
    cond_tmp: String,
    then_plan: Box<PlannedSlot>,
    else_plan: Box<PlannedSlot>,
  },
}

fn emit_phase1_tmp(
  prefix: &str,
  rhs_js: &str,
  hoisted_decls: &mut Option<&mut Vec<String>>,
  pad: &str,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) -> String {
  let tmp = ctx.fresh_tmp(prefix);
  if let Some(decls) = hoisted_decls.as_deref_mut() {
    decls.push(tmp.clone());
    let _ = writeln!(out, "{pad}{tmp} = {rhs_js};");
  } else {
    let _ = writeln!(out, "{pad}const {tmp} = {rhs_js};");
  }
  tmp
}

#[allow(clippy::too_many_arguments)]
fn plan_linear_slot_phase1(
  arg: &TypedExpr,
  lhs_name: &str,
  slot_idx: usize,
  slot: &LinearParamSlot,
  mut hoisted_decls: Option<&mut Vec<String>>,
  indent: usize,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) -> PlannedSlot {
  let pad = " ".repeat(indent);
  if is_local_param(arg, &slot.param) {
    return PlannedSlot::Noop;
  }
  if let TypedExprKind::Local { sym, idx } = &arg.kind
    && ctx.linear_transferred.get(&(sym.clone(), *idx)) == Some(&slot_idx)
  {
    let rhs_js = emit_expr(arg, ctx);
    let tmp = emit_phase1_tmp("rn", &rhs_js, &mut hoisted_decls, &pad, ctx, out);
    return PlannedSlot::Assign {
      lhs: lhs_name.to_owned(),
      tmp,
      reset_own: None,
    };
  }
  if let Some(inner_idx) = match_linear_inner_loop_handoff_with_ctx(arg, &slot.param, slot.kind, &ctx.current_ns, &ctx.cow_companions) {
    let tmp = ctx.fresh_tmp("rn");
    if let Some(decls) = hoisted_decls.as_deref_mut() {
      decls.push(tmp.clone());
    } else {
      let _ = writeln!(out, "{pad}let {tmp};");
    }
    let mut inner_bound = ctx.in_scope.clone();
    inner_bound.insert(tmp.clone());
    emit_inline_loop_stmt(
      arg,
      StmtTarget::Assign {
        lhs: &tmp,
        break_label: None,
      },
      Some((inner_idx, slot.own_flag_ident.as_str())),
      indent,
      &mut inner_bound,
      ctx,
      out,
    );
    return PlannedSlot::Assign {
      lhs: lhs_name.to_owned(),
      tmp,
      reset_own: None,
    };
  }
  if let Some((callee_ns, callee_def, call_args, _p_idx)) =
    match_cow_companion_call(arg, &slot.param, slot.kind, &ctx.current_ns, &ctx.cow_companions)
  {
    let callee_js = ctx.top_level_ident(callee_ns, callee_def);
    let mut emitted_args: Vec<String> = call_args.iter().map(|a| emit_expr(a, ctx)).collect();
    emitted_args.push(slot.own_flag_ident.clone());
    ctx.record_opt(super::JsOptFlag::InterproceduralCowHandoff);
    let call_js = format!("{callee_js}$cow({})", emitted_args.join(", "));
    let val_tmp = emit_phase1_tmp("rn", &call_js, &mut hoisted_decls, &pad, ctx, out);
    let own_tmp = emit_phase1_tmp("ro", "$cowState.own", &mut hoisted_decls, &pad, ctx, out);
    return PlannedSlot::CowCallAssign {
      lhs: lhs_name.to_owned(),
      own: slot.own_flag_ident.clone(),
      val_tmp,
      own_tmp,
    };
  }
  if slot.kind == LinearCollKind::List
    && let Some(steps) = match_chained_list_updates(arg, &slot.param)
  {
    let mut planned_steps = Vec::with_capacity(steps.len());
    for step in steps {
      match step {
        ListStepOp::Append(v) => {
          let v_js = emit_expr(v, ctx);
          let v_tmp = emit_phase1_tmp("lv", &v_js, &mut hoisted_decls, &pad, ctx, out);
          planned_steps.push(PlannedListStep::Append(v_tmp));
        }
        ListStepOp::Assoc(iv) => {
          let idx_proven_int = expr_int_abs_bound(&iv[0], ctx).is_some();
          let unboxed = ctx.unboxed_list_locals.get(&(slot.param.sym.clone(), slot.param.idx)).copied();
          let idx_js = emit_expr(&iv[0], ctx);
          let val_js = emit_expr(&iv[1], ctx);
          let idx_tmp = emit_phase1_tmp("li", &idx_js, &mut hoisted_decls, &pad, ctx, out);
          let val_tmp = emit_phase1_tmp("lv", &val_js, &mut hoisted_decls, &pad, ctx, out);
          planned_steps.push(PlannedListStep::Assoc {
            idx_tmp,
            val_tmp,
            idx_proven_int,
            unboxed,
          });
        }
      }
    }
    return PlannedSlot::ListChain {
      lhs: lhs_name.to_owned(),
      own: slot.own_flag_ident.clone(),
      steps: planned_steps,
    };
  }
  if let Some(op) = match_linear_update(arg, &slot.param, slot.kind) {
    return match op {
      LinearUpdateOp::ListAppend(v) => {
        let v_js = emit_expr(v, ctx);
        let v_tmp = emit_phase1_tmp("lv", &v_js, &mut hoisted_decls, &pad, ctx, out);
        PlannedSlot::ListChain {
          lhs: lhs_name.to_owned(),
          own: slot.own_flag_ident.clone(),
          steps: vec![PlannedListStep::Append(v_tmp)],
        }
      }
      LinearUpdateOp::ListAssoc(iv) => {
        let idx_proven_int = expr_int_abs_bound(&iv[0], ctx).is_some();
        let unboxed = ctx.unboxed_list_locals.get(&(slot.param.sym.clone(), slot.param.idx)).copied();
        let idx_js = emit_expr(&iv[0], ctx);
        let val_js = emit_expr(&iv[1], ctx);
        let idx_tmp = emit_phase1_tmp("li", &idx_js, &mut hoisted_decls, &pad, ctx, out);
        let val_tmp = emit_phase1_tmp("lv", &val_js, &mut hoisted_decls, &pad, ctx, out);
        PlannedSlot::ListChain {
          lhs: lhs_name.to_owned(),
          own: slot.own_flag_ident.clone(),
          steps: vec![PlannedListStep::Assoc {
            idx_tmp,
            val_tmp,
            idx_proven_int,
            unboxed,
          }],
        }
      }
      LinearUpdateOp::PrimMapAssoc(kvs) => {
        let mut kv_tmps = Vec::with_capacity(kvs.len() / 2);
        for kv in kvs.as_chunks::<2>().0 {
          let k_js = emit_expr(&kv[0], ctx);
          let v_js = emit_expr(&kv[1], ctx);
          let k_tmp = emit_phase1_tmp("mk", &k_js, &mut hoisted_decls, &pad, ctx, out);
          let v_tmp = emit_phase1_tmp("mv", &v_js, &mut hoisted_decls, &pad, ctx, out);
          kv_tmps.push((k_tmp, v_tmp));
        }
        PlannedSlot::PrimMapAssoc {
          lhs: lhs_name.to_owned(),
          own: slot.own_flag_ident.clone(),
          kv_tmps,
        }
      }
      LinearUpdateOp::GenMapAssoc(kvs) => {
        let mut kv_tmps = Vec::with_capacity(kvs.len());
        for e in kvs {
          let e_js = emit_expr(e, ctx);
          let tmp = emit_phase1_tmp("ma", &e_js, &mut hoisted_decls, &pad, ctx, out);
          kv_tmps.push(tmp);
        }
        PlannedSlot::GenMapAssoc {
          lhs: lhs_name.to_owned(),
          own: slot.own_flag_ident.clone(),
          kv_tmps,
        }
      }
      LinearUpdateOp::PrimMapDissoc(ks) => {
        let mut k_tmps = Vec::with_capacity(ks.len());
        for k in ks {
          let k_js = emit_expr(k, ctx);
          let tmp = emit_phase1_tmp("md", &k_js, &mut hoisted_decls, &pad, ctx, out);
          k_tmps.push(tmp);
        }
        PlannedSlot::PrimMapDissoc {
          lhs: lhs_name.to_owned(),
          own: slot.own_flag_ident.clone(),
          k_tmps,
        }
      }
      LinearUpdateOp::GenMapDissoc(ks) => {
        let mut k_tmps = Vec::with_capacity(ks.len());
        for k in ks {
          let k_js = emit_expr(k, ctx);
          let tmp = emit_phase1_tmp("md", &k_js, &mut hoisted_decls, &pad, ctx, out);
          k_tmps.push(tmp);
        }
        PlannedSlot::GenMapDissoc {
          lhs: lhs_name.to_owned(),
          own: slot.own_flag_ident.clone(),
          k_tmps,
        }
      }
      LinearUpdateOp::PrimMapMerge(ms) => {
        let mut m_tmps = Vec::with_capacity(ms.len());
        for m in ms {
          let m_js = emit_expr(m, ctx);
          let tmp = emit_phase1_tmp("mm", &m_js, &mut hoisted_decls, &pad, ctx, out);
          m_tmps.push(tmp);
        }
        PlannedSlot::PrimMapMerge {
          lhs: lhs_name.to_owned(),
          own: slot.own_flag_ident.clone(),
          m_tmps,
        }
      }
      LinearUpdateOp::GenMapMerge(ms) => {
        let mut m_tmps = Vec::with_capacity(ms.len());
        for m in ms {
          let m_js = emit_expr(m, ctx);
          let tmp = emit_phase1_tmp("mm", &m_js, &mut hoisted_decls, &pad, ctx, out);
          m_tmps.push(tmp);
        }
        PlannedSlot::GenMapMerge {
          lhs: lhs_name.to_owned(),
          own: slot.own_flag_ident.clone(),
          m_tmps,
        }
      }
      LinearUpdateOp::PrimSetInclude(xs) => {
        let mut x_tmps = Vec::with_capacity(xs.len());
        for x in xs {
          let x_js = emit_expr(x, ctx);
          let tmp = emit_phase1_tmp("si", &x_js, &mut hoisted_decls, &pad, ctx, out);
          x_tmps.push(tmp);
        }
        PlannedSlot::PrimSetInclude {
          lhs: lhs_name.to_owned(),
          own: slot.own_flag_ident.clone(),
          x_tmps,
        }
      }
      LinearUpdateOp::GenSetInclude(xs) => {
        let mut x_tmps = Vec::with_capacity(xs.len());
        for x in xs {
          let x_js = emit_expr(x, ctx);
          let tmp = emit_phase1_tmp("si", &x_js, &mut hoisted_decls, &pad, ctx, out);
          x_tmps.push(tmp);
        }
        PlannedSlot::GenSetInclude {
          lhs: lhs_name.to_owned(),
          own: slot.own_flag_ident.clone(),
          x_tmps,
        }
      }
      LinearUpdateOp::PrimSetExclude(xs) => {
        let mut x_tmps = Vec::with_capacity(xs.len());
        for x in xs {
          let x_js = emit_expr(x, ctx);
          let tmp = emit_phase1_tmp("se", &x_js, &mut hoisted_decls, &pad, ctx, out);
          x_tmps.push(tmp);
        }
        PlannedSlot::PrimSetExclude {
          lhs: lhs_name.to_owned(),
          own: slot.own_flag_ident.clone(),
          x_tmps,
        }
      }
      LinearUpdateOp::GenSetExclude(xs) => {
        let mut x_tmps = Vec::with_capacity(xs.len());
        for x in xs {
          let x_js = emit_expr(x, ctx);
          let tmp = emit_phase1_tmp("se", &x_js, &mut hoisted_decls, &pad, ctx, out);
          x_tmps.push(tmp);
        }
        PlannedSlot::GenSetExclude {
          lhs: lhs_name.to_owned(),
          own: slot.own_flag_ident.clone(),
          x_tmps,
        }
      }
    };
  }
  if let TypedExprKind::If {
    cond,
    then_branch,
    else_branch,
  } = &arg.kind
  {
    let cond_js = emit_expr(cond, ctx);
    let cond_tmp = emit_phase1_tmp("lc", &cond_js, &mut hoisted_decls, &pad, ctx, out);
    let mut local_decls = Vec::new();
    let mut then_code = String::new();
    let mut else_code = String::new();
    let (then_plan, else_plan) = if let Some(parent_decls) = hoisted_decls {
      let then_plan = plan_linear_slot_phase1(
        then_branch,
        lhs_name,
        slot_idx,
        slot,
        Some(parent_decls),
        indent + 2,
        ctx,
        &mut then_code,
      );
      let else_plan = plan_linear_slot_phase1(
        else_branch,
        lhs_name,
        slot_idx,
        slot,
        Some(parent_decls),
        indent + 2,
        ctx,
        &mut else_code,
      );
      (then_plan, else_plan)
    } else {
      let then_plan = plan_linear_slot_phase1(
        then_branch,
        lhs_name,
        slot_idx,
        slot,
        Some(&mut local_decls),
        indent + 2,
        ctx,
        &mut then_code,
      );
      let else_plan = plan_linear_slot_phase1(
        else_branch,
        lhs_name,
        slot_idx,
        slot,
        Some(&mut local_decls),
        indent + 2,
        ctx,
        &mut else_code,
      );
      for decl in &local_decls {
        let _ = writeln!(out, "{pad}let {decl};");
      }
      (then_plan, else_plan)
    };
    if !then_code.is_empty() && !else_code.is_empty() {
      let _ = writeln!(out, "{pad}if ({cond_tmp}) {{");
      out.push_str(&then_code);
      let _ = writeln!(out, "{pad}}} else {{");
      out.push_str(&else_code);
      let _ = writeln!(out, "{pad}}}");
    } else if !then_code.is_empty() {
      let _ = writeln!(out, "{pad}if ({cond_tmp}) {{");
      out.push_str(&then_code);
      let _ = writeln!(out, "{pad}}}");
    } else if !else_code.is_empty() {
      let _ = writeln!(out, "{pad}if (!{cond_tmp}) {{");
      out.push_str(&else_code);
      let _ = writeln!(out, "{pad}}}");
    }
    return PlannedSlot::If {
      cond_tmp,
      then_plan: Box::new(then_plan),
      else_plan: Box::new(else_plan),
    };
  }
  let rhs_js = emit_expr(arg, ctx);
  let tmp = emit_phase1_tmp("rn", &rhs_js, &mut hoisted_decls, &pad, ctx, out);
  PlannedSlot::Assign {
    lhs: lhs_name.to_owned(),
    tmp,
    reset_own: Some(slot.own_flag_ident.clone()),
  }
}

fn emit_planned_slot_phase2(plan: PlannedSlot, indent: usize, out: &mut String) {
  let pad = " ".repeat(indent);
  match plan {
    PlannedSlot::Noop => {}
    PlannedSlot::Assign { lhs, tmp, reset_own } => {
      let _ = writeln!(out, "{pad}{lhs} = {tmp};");
      if let Some(own) = reset_own {
        let _ = writeln!(out, "{pad}{own} = false;");
      }
    }
    PlannedSlot::CowCallAssign {
      lhs,
      own,
      val_tmp,
      own_tmp,
    } => {
      let _ = writeln!(out, "{pad}{lhs} = {val_tmp};");
      let _ = writeln!(out, "{pad}{own} = {own_tmp};");
    }
    PlannedSlot::ListChain { lhs, own, steps } => {
      let mut guaranteed_owned = false;
      for step in steps {
        match step {
          PlannedListStep::Append(val_tmp) => {
            if !guaranteed_owned {
              let _ = writeln!(out, "{pad}if (!{own}) {{ {lhs} = {lhs}.slice(); {own} = true; }}");
              guaranteed_owned = true;
            }
            let _ = writeln!(out, "{pad}{lhs}.push({val_tmp});");
          }
          PlannedListStep::Assoc {
            idx_tmp,
            val_tmp,
            idx_proven_int,
            unboxed,
          } => {
            if let Some(ub) = unboxed {
              let stored = if ub == super::UnboxedListKind::BoolU8 {
                format!("({val_tmp} ? 1 : 0)")
              } else {
                val_tmp
              };
              if idx_proven_int {
                let _ = writeln!(
                  out,
                  "{pad}if ({idx_tmp} < 0 || {idx_tmp} >= {lhs}.length) throw new RangeError(`list index ${{ {idx_tmp} }} out of bounds (len ${{ {lhs}.length }})`); {lhs}[{idx_tmp}] = {stored};"
                );
              } else {
                let _ = writeln!(
                  out,
                  "{pad}if (!Number.isInteger({idx_tmp}) || {idx_tmp} < 0 || {idx_tmp} >= {lhs}.length) throw new RangeError(`list index ${{ {idx_tmp} }} out of bounds (len ${{ {lhs}.length }})`); {lhs}[{idx_tmp}] = {stored};"
                );
              }
              guaranteed_owned = true;
            } else {
              emit_cow_list_assoc_step(&lhs, &own, &idx_tmp, &val_tmp, idx_proven_int, &mut guaranteed_owned, &pad, out);
            }
          }
        }
      }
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
    PlannedSlot::If {
      cond_tmp,
      then_plan,
      else_plan,
    } => {
      let then_is_noop = matches!(*then_plan, PlannedSlot::Noop);
      let else_is_noop = matches!(*else_plan, PlannedSlot::Noop);
      if then_is_noop && else_is_noop {
        return;
      }
      if else_is_noop {
        let _ = writeln!(out, "{pad}if ({cond_tmp}) {{");
        emit_planned_slot_phase2(*then_plan, indent + 2, out);
        let _ = writeln!(out, "{pad}}}");
      } else if then_is_noop {
        let _ = writeln!(out, "{pad}if (!{cond_tmp}) {{");
        emit_planned_slot_phase2(*else_plan, indent + 2, out);
        let _ = writeln!(out, "{pad}}}");
      } else {
        let _ = writeln!(out, "{pad}if ({cond_tmp}) {{");
        emit_planned_slot_phase2(*then_plan, indent + 2, out);
        let _ = writeln!(out, "{pad}}} else {{");
        emit_planned_slot_phase2(*else_plan, indent + 2, out);
        let _ = writeln!(out, "{pad}}}");
      }
    }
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
  let pad = " ".repeat(indent);
  let mut plans = Vec::with_capacity(fixed_params.len());

  // Phase 1: evaluate all next-iteration operands into temporaries before mutating any container.
  for (idx, (lhs_name, _)) in fixed_params.iter().enumerate() {
    let arg_opt = args.get(idx);
    if let Some(slot) = slots.get(idx).and_then(Option::as_ref) {
      if let Some(arg) = arg_opt {
        plans.push(plan_linear_slot_phase1(arg, lhs_name, idx, slot, None, indent, ctx, out));
      } else {
        let tmp = ctx.fresh_tmp("rn");
        let _ = writeln!(out, "{pad}const {tmp} = $none;");
        plans.push(PlannedSlot::Assign {
          lhs: lhs_name.clone(),
          tmp,
          reset_own: Some(slot.own_flag_ident.clone()),
        });
      }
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
    emit_planned_slot_phase2(plan, indent, out);
  }
  let _ = writeln!(out, "{pad}continue;");
}

#[allow(clippy::too_many_arguments)]
fn emit_cow_list_assoc_step(
  lhs: &str,
  own: &str,
  idx_tmp: &str,
  val_tmp: &str,
  idx_proven_int: bool,
  guaranteed_owned: &mut bool,
  pad: &str,
  out: &mut String,
) {
  if idx_proven_int {
    if *guaranteed_owned {
      let _ = writeln!(
        out,
        "{pad}if ({idx_tmp} < 0 || {idx_tmp} >= {lhs}.length) $listAssocCow({lhs}, true, {idx_tmp}, {val_tmp}); else {lhs}[{idx_tmp}] = {val_tmp};"
      );
    } else {
      let _ = writeln!(
        out,
        "{pad}if ({idx_tmp} < 0 || {idx_tmp} >= {lhs}.length) $listAssocCow({lhs}, {own}, {idx_tmp}, {val_tmp}); else {{ if (!{own}) {{ {lhs} = {lhs}.slice(); {own} = true; }} {lhs}[{idx_tmp}] = {val_tmp}; }}"
      );
      *guaranteed_owned = true;
    }
  } else {
    let own_arg = if *guaranteed_owned { "true" } else { own };
    let _ = writeln!(out, "{pad}{lhs} = $listAssocCow({lhs}, {own_arg}, {idx_tmp}, {val_tmp});");
    if !*guaranteed_owned {
      let _ = writeln!(out, "{pad}{own} = true;");
      *guaranteed_owned = true;
    }
  }
}

fn extract_list_assoc_step<'a>(expr: &'a TypedExpr, param: &TypedParam) -> Option<(&'a TypedExpr, &'a TypedExpr, &'a TypedExpr)> {
  if let Some((receiver, method, args)) = extract_method_or_trait_call(expr, param)
    && method == "assoc"
    && args.len() == 2
  {
    return Some((receiver, &args[0], &args[1]));
  }
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeListAssoc,
      args,
    } if args.len() == 3 => Some((&args[0], &args[1], &args[2])),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS
      && callee_def.as_ref() == "assoc"
      && args.len() == 3
      && classify_coll_type(&args[0].ty) == Some(LinearCollKind::List) =>
    {
      Some((&args[0], &args[1], &args[2]))
    }
    _ => None,
  }
}

fn match_chained_list_assoc<'a>(expr: &'a TypedExpr, param: &TypedParam) -> Option<Vec<(&'a TypedExpr, &'a TypedExpr)>> {
  let mut rev_steps = Vec::new();
  let mut cur = expr;
  while let Some((receiver, idx, val)) = extract_list_assoc_step(cur, param) {
    rev_steps.push((idx, val));
    cur = receiver;
    if is_local_param(cur, param) {
      rev_steps.reverse();
      return Some(rev_steps);
    }
  }
  None
}

/// In a linear COW loop tracking list parameter `p` with `$own_N`, emit a tail-exit
/// `(.assoc p idx val)` (or chained `(.assoc (.assoc p ...) ...)`) using `$own_N`
/// so iteration-0 exits still clone (`$own_N === false`) while owned exits mutate in place.
pub(super) fn try_emit_linear_tail_exit_list_assoc(
  expr: &TypedExpr,
  target: StmtTarget<'_>,
  indent: usize,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) -> bool {
  let Some(rp) = ctx.recur_params.as_ref() else {
    return false;
  };
  if !rp.has_linear_slots() {
    return false;
  }

  let mut matched = None;
  for (slot_idx, slot_opt) in rp.linear_slots.iter().enumerate() {
    let Some(slot) = slot_opt else {
      continue;
    };
    if slot.kind != LinearCollKind::List {
      continue;
    }
    let Some((lhs_name, _)) = rp.fixed_params.get(slot_idx) else {
      continue;
    };
    // Verify `slot.param` is not shadowed in the current scope.
    let current_js_ident = ctx
      .local_renames
      .get(&(slot.param.sym.clone(), slot.param.idx))
      .cloned()
      .unwrap_or_else(|| mangle_local(&slot.param));
    if current_js_ident != *lhs_name {
      continue;
    }
    if let Some(steps) = match_chained_list_assoc(expr, &slot.param)
      && steps
        .iter()
        .all(|(idx, val)| !expr_mentions_local(idx, &slot.param) && !expr_mentions_local(val, &slot.param))
    {
      matched = Some((lhs_name.clone(), slot.own_flag_ident.clone(), steps));
      break;
    }
  }

  let Some((lhs_name, own_ident, steps)) = matched else {
    return false;
  };

  let pad = " ".repeat(indent);
  let mut planned = Vec::with_capacity(steps.len());
  for (idx_expr, val_expr) in steps {
    let idx_proven_int = expr_int_abs_bound(idx_expr, ctx).is_some();
    let idx_js = emit_expr(idx_expr, ctx);
    let val_js = emit_expr(val_expr, ctx);
    let idx_tmp = ctx.fresh_tmp("li");
    let val_tmp = ctx.fresh_tmp("lv");
    let _ = writeln!(out, "{pad}const {idx_tmp} = {idx_js};");
    let _ = writeln!(out, "{pad}const {val_tmp} = {val_js};");
    planned.push((idx_tmp, val_tmp, idx_proven_int));
  }

  let mut guaranteed_owned = false;
  for (idx_tmp, val_tmp, idx_proven_int) in planned {
    emit_cow_list_assoc_step(
      &lhs_name,
      &own_ident,
      &idx_tmp,
      &val_tmp,
      idx_proven_int,
      &mut guaranteed_owned,
      &pad,
      out,
    );
  }
  if ctx.cow_return_mode && matches!(target, StmtTarget::Return) {
    let _ = writeln!(out, "{pad}$cowState.own = true;");
  }
  emit_leaf_to_target(&lhs_name, target, indent, out);
  true
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_let_linear_list_assoc(
  lhs_name: &str,
  own_ident: &str,
  idx_expr: &TypedExpr,
  val_expr: &TypedExpr,
  dest_ident: &str,
  decl_kw: &str,
  indent: usize,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  let pad = " ".repeat(indent);
  let idx_proven_int = expr_int_abs_bound(idx_expr, ctx).is_some();
  let idx_js = emit_expr(idx_expr, ctx);
  let val_js = emit_expr(val_expr, ctx);
  let idx_tmp = ctx.fresh_tmp("li");
  let val_tmp = ctx.fresh_tmp("lv");
  let _ = writeln!(out, "{pad}const {idx_tmp} = {idx_js};");
  let _ = writeln!(out, "{pad}const {val_tmp} = {val_js};");
  let mut guaranteed_owned = false;
  emit_cow_list_assoc_step(
    lhs_name,
    own_ident,
    &idx_tmp,
    &val_tmp,
    idx_proven_int,
    &mut guaranteed_owned,
    &pad,
    out,
  );
  let _ = writeln!(out, "{pad}{decl_kw} {dest_ident} = {lhs_name};");
}
