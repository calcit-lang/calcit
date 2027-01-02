//! Wave 2 type-directed JS fast paths:
//! - Local non-escaping `Option` / `Result` match & combinator lowering (zero-allocation
//!   `map:get` / `list:first` / `list:last` / constructor fusion and inline closures).
//! - Built-in primitive & collection dot-method devirtualization (`List`, `Map`, `Set`,
//!   `String`, `Number`, `Bool`, `Buffer`).

use std::collections::HashSet;
use std::fmt::Write as _;

use calcit_core::calcit::{CALCIT_INTERNAL_NS, CORE_NS, CalcitProc, CalcitTypeAnnotation};
use calcit_core::typed_ir::{TypedExpr, TypedExprKind, TypedFn, TypedMatchArm, TypedMatchPattern, TypedParam};

use super::EmitContext;
use super::defs::{body_has_recur, expr_has_await_js, expr_has_recur, expr_mutates_local, exprs_mutate_local};
use super::expr::{
  StmtTarget, emit_body_to_target, emit_expr, emit_leaf_to_target, emit_stmt_to_target, expr_int_abs_bound, extract_inline_loop_call,
};
use super::mangle::{mangle_ident, mangle_local};
use super::nominal::{
  DevirtResolution, can_use_strict_js_eq, concrete_nominal_type_id, enum_id, is_primitive_js_key_type, is_primitive_map_key,
  is_simple_pure_expr, is_string_type, map_value_never_js_undefined,
};

/// Match `(&map:get m k)`, `(get m k)`, or `(.get m k)` when `m` is a `Map` with a primitive JS key.
pub(super) fn extract_prim_map_get_args(expr: &TypedExpr) -> Option<(&TypedExpr, &TypedExpr)> {
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeMapGet,
      args,
    } if args.len() == 2 && is_primitive_map_key(&args[0], &args[1]) => Some((&args[0], &args[1])),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS
      && callee_def.as_ref() == "get"
      && args.len() == 2
      && matches!(
        CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref(),
        CalcitTypeAnnotation::Map(_, _)
      )
      && is_primitive_map_key(&args[0], &args[1]) =>
    {
      Some((&args[0], &args[1]))
    }
    TypedExprKind::CallMethod { receiver, method, args }
      if method.as_ref() == "get"
        && args.len() == 1
        && matches!(
          CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
          CalcitTypeAnnotation::Map(_, _)
        )
        && is_primitive_map_key(receiver, &args[0]) =>
    {
      Some((receiver, &args[0]))
    }
    TypedExprKind::TraitCall {
      receiver, method, args, ..
    } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "get"
      && args.len() == 1
      && matches!(
        CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
        CalcitTypeAnnotation::Map(_, _)
      )
      && is_primitive_map_key(receiver, &args[0]) =>
    {
      Some((receiver, &args[0]))
    }
    _ => None,
  }
}

/// Match `(&list:first xs)` / `(first xs)` / `(.first xs)` (`is_first = true`)
/// or `(&list:last xs)` / `(last xs)` / `(.last xs)` (`is_first = false`) on a `List`.
pub(super) fn extract_list_first_or_last_arg(expr: &TypedExpr) -> Option<(&TypedExpr, bool)> {
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeListFirst,
      args,
    } if args.len() == 1 => Some((&args[0], true)),
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeListLast,
      args,
    } if args.len() == 1 => Some((&args[0], false)),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS
      && matches!(callee_def.as_ref(), "first" | "last")
      && args.len() == 1
      && matches!(
        CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref(),
        CalcitTypeAnnotation::List(_)
      ) =>
    {
      Some((&args[0], callee_def.as_ref() == "first"))
    }
    TypedExprKind::CallMethod { receiver, method, args }
      if matches!(method.as_ref(), "first" | "last")
        && args.is_empty()
        && matches!(
          CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
          CalcitTypeAnnotation::List(_)
        ) =>
    {
      Some((receiver, method.as_ref() == "first"))
    }
    TypedExprKind::TraitCall {
      receiver, method, args, ..
    } if matches!(method.ref_str().trim_start_matches('.').trim_start_matches(':'), "first" | "last")
      && args.is_empty()
      && matches!(
        CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
        CalcitTypeAnnotation::List(_)
      ) =>
    {
      Some((
        receiver,
        method.ref_str().trim_start_matches('.').trim_start_matches(':') == "first",
      ))
    }
    _ => None,
  }
}

/// Match `(&list:nth xs i)`, `(nth xs i)`, `(get xs i)`, or `(.get xs i)` / `(.nth xs i)` on a `List`.
pub(super) fn extract_list_get_args(expr: &TypedExpr) -> Option<(&TypedExpr, &TypedExpr)> {
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeListNth,
      args,
    } if args.len() == 2 => Some((&args[0], &args[1])),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if (callee_ns.as_ref() == CORE_NS || callee_ns.as_ref() == CALCIT_INTERNAL_NS)
      && matches!(callee_def.as_ref(), "nth" | "&seq-list-nth" | "get")
      && args.len() == 2
      && matches!(
        CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref(),
        CalcitTypeAnnotation::List(_)
      ) =>
    {
      Some((&args[0], &args[1]))
    }
    TypedExprKind::CallMethod { receiver, method, args }
      if matches!(method.as_ref(), "nth" | "get")
        && args.len() == 1
        && matches!(
          CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
          CalcitTypeAnnotation::List(_)
        ) =>
    {
      Some((receiver, &args[0]))
    }
    TypedExprKind::TraitCall {
      receiver, method, args, ..
    } if matches!(method.ref_str().trim_start_matches('.').trim_start_matches(':'), "nth" | "get")
      && args.len() == 1
      && matches!(
        CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
        CalcitTypeAnnotation::List(_)
      ) =>
    {
      Some((receiver, &args[0]))
    }
    _ => None,
  }
}

/// Match `(&buffer:get buf i)`, `(get buf i)`, or `(.get buf i)` on a `Buffer`.
pub(super) fn extract_buffer_get_args(expr: &TypedExpr) -> Option<(&TypedExpr, &TypedExpr)> {
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeBufferGet,
      args,
    } if args.len() == 2 => Some((&args[0], &args[1])),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if (callee_ns.as_ref() == CORE_NS || callee_ns.as_ref() == CALCIT_INTERNAL_NS)
      && matches!(callee_def.as_ref(), "get" | "buffer:get")
      && args.len() == 2
      && matches!(
        CalcitTypeAnnotation::expand_schema_alias(&args[0].ty).as_ref(),
        CalcitTypeAnnotation::Buffer
      ) =>
    {
      Some((&args[0], &args[1]))
    }
    TypedExprKind::CallMethod { receiver, method, args }
      if method.as_ref() == "get"
        && args.len() == 1
        && matches!(
          CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
          CalcitTypeAnnotation::Buffer
        ) =>
    {
      Some((receiver, &args[0]))
    }
    TypedExprKind::TraitCall {
      receiver, method, args, ..
    } if method.ref_str().trim_start_matches('.').trim_start_matches(':') == "get"
      && args.len() == 1
      && matches!(
        CalcitTypeAnnotation::expand_schema_alias(&receiver.ty).as_ref(),
        CalcitTypeAnnotation::Buffer
      ) =>
    {
      Some((receiver, &args[0]))
    }
    _ => None,
  }
}

fn is_inlineable_lambda(f: &TypedFn, expected_params: usize) -> bool {
  !f.is_async
    && f.rest_param.is_none()
    && f.params.len() == expected_params
    && !body_has_recur(&f.body)
    && !f.body.iter().any(expr_has_await_js)
}

fn extract_simple_inline_lambda(expr: &TypedExpr, expected_params: usize) -> Option<(&TypedFn, &TypedExpr)> {
  let TypedExprKind::Lambda(f) = &expr.kind else {
    return None;
  };
  if !is_inlineable_lambda(f, expected_params) || f.body.len() != 1 {
    return None;
  }
  let body_expr = &f.body[0];
  if matches!(
    body_expr.kind,
    TypedExprKind::Let { .. } | TypedExprKind::Match { .. } | TypedExprKind::Do(_)
  ) {
    return None;
  }
  Some((f, body_expr))
}

fn is_simple_non_block_expr(expr: &TypedExpr) -> bool {
  !matches!(
    expr.kind,
    TypedExprKind::Let { .. } | TypedExprKind::Match { .. } | TypedExprKind::Do(_) | TypedExprKind::Recur(_)
  ) && !expr_has_await_js(expr)
}

/// Emit `(.get-or xs idx fallback)` / `(list:get-or xs idx fallback)` / `(.unwrap-or (.get xs idx) fallback)`
/// with bounds-checked inline fast paths and unboxed `TypedArray` support (`Uint8Array` / `Float64Array` / `Int32Array`).
pub(super) fn emit_list_get_or(xs: &TypedExpr, idx: &TypedExpr, fallback: &TypedExpr, ctx: &mut EmitContext<'_>) -> String {
  let xs_simple = is_simple_pure_expr(xs);
  let idx_simple = is_simple_pure_expr(idx);
  let fb_simple = is_simple_pure_expr(fallback);
  let idx_proven_int = expr_int_abs_bound(idx, ctx).is_some();
  let xs_unboxed = match &xs.kind {
    TypedExprKind::Local { sym, idx: lidx } => ctx.unboxed_list_locals.get(&(sym.clone(), *lidx)).copied(),
    _ => None,
  };
  let format_list_access = |xs_ref: &str, idx_ref: &str, fb_js: &str| {
    let elem_read = if xs_unboxed == Some(super::UnboxedListKind::BoolU8) {
      format!("(({xs_ref})[{idx_ref}] !== 0)")
    } else {
      format!("({xs_ref})[{idx_ref}]")
    };
    if idx_proven_int {
      format!("((({idx_ref}) >= 0 && ({idx_ref}) < ({xs_ref}).length) ? {elem_read} : ({fb_js}))")
    } else if xs_unboxed.is_some() {
      format!("((Number.isInteger({idx_ref}) && ({idx_ref}) >= 0 && ({idx_ref}) < ({xs_ref}).length) ? {elem_read} : ({fb_js}))")
    } else {
      format!(
        "(Number.isInteger({idx_ref}) ? ((({idx_ref}) >= 0 && ({idx_ref}) < ({xs_ref}).length) ? {elem_read} : ({fb_js})) : $listGetOr({xs_ref}, {idx_ref}, {fb_js}))"
      )
    }
  };
  if xs_simple && idx_simple && fb_simple {
    let r = emit_expr(xs, ctx);
    let i_js = emit_expr(idx, ctx);
    let d_js = emit_expr(fallback, ctx);
    return format_list_access(&r, &i_js, &d_js);
  }
  if fb_simple && ctx.hoisted_temps.is_some() {
    let lx = if xs_simple { None } else { ctx.try_alloc_hoisted_temp("lx") };
    let li = if idx_simple { None } else { ctx.try_alloc_hoisted_temp("li") };
    let r = emit_expr(xs, ctx);
    let i_js = emit_expr(idx, ctx);
    let d_js = emit_expr(fallback, ctx);
    let xs_ref = lx.as_deref().unwrap_or(&r);
    let idx_ref = li.as_deref().unwrap_or(&i_js);
    let access = format_list_access(xs_ref, idx_ref, &d_js);
    return match (lx, li) {
      (Some(tx), Some(ti)) => format!("(({tx} = ({r})), ({ti} = ({i_js})), {access})"),
      (Some(tx), None) => format!("(({tx} = ({r})), {access})"),
      (None, Some(ti)) => format!("(({ti} = ({i_js})), {access})"),
      (None, None) => access,
    };
  }
  let r = emit_expr(xs, ctx);
  let i_js = emit_expr(idx, ctx);
  let d_js = emit_expr(fallback, ctx);
  if xs_unboxed.is_some() {
    if ctx.hoisted_temps.is_some() {
      let li = if idx_simple { None } else { ctx.try_alloc_hoisted_temp("li") };
      let ld = if fb_simple { None } else { ctx.try_alloc_hoisted_temp("ld") };
      let idx_ref = li.as_deref().unwrap_or(&i_js);
      let fb_ref = ld.as_deref().unwrap_or(&d_js);
      let access = format_list_access(&r, idx_ref, fb_ref);
      return match (li, ld) {
        (Some(ti), Some(td)) => format!("(({ti} = ({i_js})), ({td} = ({d_js})), {access})"),
        (Some(ti), None) => format!("(({ti} = ({i_js})), {access})"),
        (None, Some(td)) => format!("(({td} = ({d_js})), {access})"),
        (None, None) => access,
      };
    }
    let access = format_list_access("$lx", "$li", "$ld");
    return format!("((($lx, $li, $ld) => {access})({r}, {i_js}, {d_js}))");
  }
  format!("$listGetOr({r}, {i_js}, {d_js})")
}

/// Emit `(.unwrap-or opt fallback)` / `(option:unwrap-or opt fallback)` with non-escaping fusion.
pub(super) fn emit_option_unwrap_or(opt: &TypedExpr, fallback: &TypedExpr, ctx: &mut EmitContext<'_>) -> String {
  if let Some((m, k)) = extract_prim_map_get_args(opt) {
    if map_value_never_js_undefined(ctx.program, m) {
      let m_js = emit_expr(m, ctx);
      let k_js = emit_expr(k, ctx);
      let fb_js = emit_expr(fallback, ctx);
      if is_simple_pure_expr(fallback)
        && let Some(tmp) = ctx.try_alloc_hoisted_temp("mv")
      {
        return format!("((({tmp} = ({m_js}).get({k_js})) !== undefined) ? {tmp} : ({fb_js}))");
      }
      return format!("$mapGetPrimOr({m_js}, {k_js}, {fb_js})");
    }
    if is_simple_pure_expr(fallback) && is_simple_pure_expr(m) && is_simple_pure_expr(k) {
      let m_js = emit_expr(m, ctx);
      let k_js = emit_expr(k, ctx);
      let fb_js = emit_expr(fallback, ctx);
      return format!("(({m_js}).has({k_js}) ? ({m_js}).get({k_js}) : ({fb_js}))");
    }
  }
  if is_simple_pure_expr(fallback) {
    if let Some((xs, idx)) = extract_list_get_args(opt) {
      return emit_list_get_or(xs, idx, fallback, ctx);
    }
    if let Some((buf, idx)) = extract_buffer_get_args(opt) {
      let buf_simple = is_simple_pure_expr(buf);
      let idx_simple = is_simple_pure_expr(idx);
      let idx_proven_int = expr_int_abs_bound(idx, ctx).is_some();
      let format_buf_access = |buf_ref: &str, idx_ref: &str, fb_js: &str| {
        if idx_proven_int {
          format!("((({idx_ref}) >= 0 && ({idx_ref}) < ({buf_ref}).length) ? ({buf_ref})[{idx_ref}] : ({fb_js}))")
        } else {
          format!(
            "((Number.isInteger({idx_ref}) && ({idx_ref}) >= 0 && ({idx_ref}) < ({buf_ref}).length) ? ({buf_ref})[{idx_ref}] : ({fb_js}))"
          )
        }
      };
      if buf_simple && idx_simple {
        let r = emit_expr(buf, ctx);
        let i_js = emit_expr(idx, ctx);
        let d_js = emit_expr(fallback, ctx);
        return format_buf_access(&r, &i_js, &d_js);
      }
      if ctx.hoisted_temps.is_some() {
        let lx = if buf_simple { None } else { ctx.try_alloc_hoisted_temp("lx") };
        let li = if idx_simple { None } else { ctx.try_alloc_hoisted_temp("li") };
        let r = emit_expr(buf, ctx);
        let i_js = emit_expr(idx, ctx);
        let d_js = emit_expr(fallback, ctx);
        let buf_ref = lx.as_deref().unwrap_or(&r);
        let idx_ref = li.as_deref().unwrap_or(&i_js);
        let access = format_buf_access(buf_ref, idx_ref, &d_js);
        return match (lx, li) {
          (Some(tx), Some(ti)) => format!("(({tx} = ({r})), ({ti} = ({i_js})), {access})"),
          (Some(tx), None) => format!("(({tx} = ({r})), {access})"),
          (None, Some(ti)) => format!("(({ti} = ({i_js})), {access})"),
          (None, None) => access,
        };
      }
    }
    if let Some((xs, is_first)) = extract_list_first_or_last_arg(opt)
      && is_simple_pure_expr(xs)
    {
      let xs_js = emit_expr(xs, ctx);
      let fb_js = emit_expr(fallback, ctx);
      let elem_js = if is_first {
        format!("({xs_js})[0]")
      } else {
        format!("({xs_js})[({xs_js}).length - 1]")
      };
      return format!("(({xs_js}).length > 0 ? {elem_js} : ({fb_js}))");
    }
    if matches!(opt.kind, TypedExprKind::Local { .. }) {
      let opt_js = emit_expr(opt, ctx);
      let fb_js = emit_expr(fallback, ctx);
      return format!("(({opt_js}).tag === \"some\" ? ({opt_js}).$0 : ({fb_js}))");
    }
  }
  format!("$optionUnwrapOr({}, {})", emit_expr(opt, ctx), emit_expr(fallback, ctx))
}

/// Emit `(.unwrap-or-else opt f)` / `(option:unwrap-or-else opt f)` inlining simple 0-arg lambdas.
pub(super) fn emit_option_unwrap_or_else(opt: &TypedExpr, f: &TypedExpr, ctx: &mut EmitContext<'_>) -> String {
  if let Some((_, body_expr)) = extract_simple_inline_lambda(f, 0) {
    if let Some((m, k)) = extract_prim_map_get_args(opt) {
      if map_value_never_js_undefined(ctx.program, m)
        && let Some(tmp) = ctx.try_alloc_hoisted_temp("mv")
      {
        let m_js = emit_expr(m, ctx);
        let k_js = emit_expr(k, ctx);
        let body_js = emit_expr(body_expr, ctx);
        return format!("((({tmp} = ({m_js}).get({k_js})) !== undefined) ? {tmp} : ({body_js}))");
      }
      if is_simple_pure_expr(m) && is_simple_pure_expr(k) {
        let m_js = emit_expr(m, ctx);
        let k_js = emit_expr(k, ctx);
        let body_js = emit_expr(body_expr, ctx);
        return format!("(({m_js}).has({k_js}) ? ({m_js}).get({k_js}) : ({body_js}))");
      }
    }
    if matches!(opt.kind, TypedExprKind::Local { .. }) {
      let opt_js = emit_expr(opt, ctx);
      let body_js = emit_expr(body_expr, ctx);
      return format!("(({opt_js}).tag === \"some\" ? ({opt_js}).$0 : ({body_js}))");
    }
  }
  format!("$optionUnwrapOrElse({}, {})", emit_expr(opt, ctx), emit_expr(f, ctx))
}

/// Emit `(.or opt other)` / `(option:or opt other)` inline when safe.
pub(super) fn emit_option_or(opt: &TypedExpr, other: &TypedExpr, ctx: &mut EmitContext<'_>) -> String {
  if matches!(opt.kind, TypedExprKind::Local { .. }) && is_simple_pure_expr(other) {
    let opt_js = emit_expr(opt, ctx);
    let other_js = emit_expr(other, ctx);
    return format!("(({opt_js}).tag === \"some\" ? ({opt_js}) : ({other_js}))");
  }
  format!("$optionOr({}, {})", emit_expr(opt, ctx), emit_expr(other, ctx))
}

/// Emit `(.or-else opt f)` / `(option:or-else opt f)` inline when safe.
pub(super) fn emit_option_or_else(opt: &TypedExpr, f: &TypedExpr, ctx: &mut EmitContext<'_>) -> String {
  if matches!(opt.kind, TypedExprKind::Local { .. })
    && let Some((_, body_expr)) = extract_simple_inline_lambda(f, 0)
  {
    let opt_js = emit_expr(opt, ctx);
    let body_js = emit_expr(body_expr, ctx);
    return format!("(({opt_js}).tag === \"some\" ? ({opt_js}) : ({body_js}))");
  }
  format!("$optionOrElse({}, {})", emit_expr(opt, ctx), emit_expr(f, ctx))
}

/// Emit `(.unwrap-or res fallback)` / `(result:unwrap-or res fallback)` inline when safe.
pub(super) fn emit_result_unwrap_or(res: &TypedExpr, fallback: &TypedExpr, ctx: &mut EmitContext<'_>) -> String {
  if matches!(res.kind, TypedExprKind::Local { .. }) && is_simple_pure_expr(fallback) {
    let res_js = emit_expr(res, ctx);
    let fb_js = emit_expr(fallback, ctx);
    return format!("(({res_js}).tag === \"ok\" ? ({res_js}).$0 : ({fb_js}))");
  }
  format!("$resultUnwrapOr({}, {})", emit_expr(res, ctx), emit_expr(fallback, ctx))
}

struct TwoVariantArms<'a> {
  primary_bindings: Option<&'a [TypedParam]>,
  primary_body: &'a TypedExpr,
  secondary_bindings: Option<&'a [TypedParam]>,
  secondary_body: &'a TypedExpr,
}

/// Extract an exhaustive 2-variant match (such as `Option` `:some`/`:none` or `Result` `:ok`/`:err`)
/// with validated arities, handling both arm orders and trailing wildcards.
fn extract_two_variant_arms<'a>(
  arms: &'a [TypedMatchArm],
  primary_tag: &str,
  primary_arity: usize,
  secondary_tag: &str,
  secondary_arity: usize,
) -> Option<TwoVariantArms<'a>> {
  let mut primary: Option<(&'a [TypedParam], &'a TypedExpr)> = None;
  let mut secondary: Option<(&'a [TypedParam], &'a TypedExpr)> = None;
  let mut wildcard: Option<&'a TypedExpr> = None;

  for arm in arms {
    match &arm.pattern {
      TypedMatchPattern::Variant { tag, bindings, .. } => {
        if tag.ref_str() == primary_tag {
          if primary.is_some() || bindings.len() != primary_arity {
            return None;
          }
          primary = Some((bindings.as_slice(), &arm.body));
        } else if tag.ref_str() == secondary_tag {
          if secondary.is_some() || bindings.len() != secondary_arity {
            return None;
          }
          secondary = Some((bindings.as_slice(), &arm.body));
        } else {
          return None;
        }
      }
      TypedMatchPattern::Wildcard => {
        wildcard = Some(&arm.body);
        break;
      }
    }
  }

  let (primary_bindings, primary_body) = match (primary, wildcard) {
    (Some((b, body)), _) => (Some(b), body),
    (None, Some(w)) => (None, w),
    (None, None) => return None,
  };
  let (secondary_bindings, secondary_body) = match (secondary, wildcard) {
    (Some((b, body)), _) => (Some(b), body),
    (None, Some(w)) => (None, w),
    (None, None) => return None,
  };

  Some(TwoVariantArms {
    primary_bindings,
    primary_body,
    secondary_bindings,
    secondary_body,
  })
}

fn binding_is_passthrough_or_unused(bindings: Option<&[TypedParam]>, body: &TypedExpr) -> Option<bool> {
  match bindings {
    None => Some(false),
    Some([]) => Some(false),
    Some([param]) => {
      if param.sym.as_ref() == "_" {
        return Some(false);
      }
      if let TypedExprKind::Local { sym, idx } = &body.kind
        && sym == &param.sym
        && *idx == param.idx
      {
        return Some(true);
      }
      None
    }
    _ => None,
  }
}

/// Returns `true` when [`try_emit_inline_option_result_match_expr`] can emit `match`
/// as an inline ternary expression without wrapping in an IIFE.
pub(super) fn can_inline_option_result_match_expr(scrutinee: &TypedExpr, arms: &[TypedMatchArm], ctx: &EmitContext<'_>) -> bool {
  if let Some(two) = extract_two_variant_arms(arms, "some", 1, "none", 0)
    && is_simple_non_block_expr(two.primary_body)
    && is_simple_non_block_expr(two.secondary_body)
    && binding_is_passthrough_or_unused(two.primary_bindings, two.primary_body).is_some()
  {
    if let Some((m, k)) = extract_prim_map_get_args(scrutinee) {
      if map_value_never_js_undefined(ctx.program, m) && ctx.hoisted_temps.is_some() {
        return true;
      }
      if is_simple_pure_expr(m) && is_simple_pure_expr(k) {
        return true;
      }
    }
    if let Some((xs, _)) = extract_list_first_or_last_arg(scrutinee)
      && is_simple_pure_expr(xs)
    {
      return true;
    }
    if matches!(scrutinee.kind, TypedExprKind::Local { .. })
      && concrete_nominal_type_id(ctx.program, &scrutinee.ty).as_deref() == Some("calcit.core/Option")
    {
      return true;
    }
  }

  matches!(scrutinee.kind, TypedExprKind::Local { .. })
    && concrete_nominal_type_id(ctx.program, &scrutinee.ty).as_deref() == Some("calcit.core/Result")
    && extract_two_variant_arms(arms, "ok", 1, "err", 1).is_some_and(|two| {
      is_simple_non_block_expr(two.primary_body)
        && is_simple_non_block_expr(two.secondary_body)
        && binding_is_passthrough_or_unused(two.primary_bindings, two.primary_body).is_some()
        && binding_is_passthrough_or_unused(two.secondary_bindings, two.secondary_body).is_some()
    })
}

/// Fast path for `TypedExprKind::Match` in expression position to avoid wrapping simple
/// exhaustive `Option` / `Result` matches in an IIFE `(() => { ... })()`.
pub(super) fn try_emit_inline_option_result_match_expr(
  scrutinee: &TypedExpr,
  arms: &[TypedMatchArm],
  ctx: &mut EmitContext<'_>,
) -> Option<String> {
  if let Some(two) = extract_two_variant_arms(arms, "some", 1, "none", 0)
    && is_simple_non_block_expr(two.primary_body)
    && is_simple_non_block_expr(two.secondary_body)
    && let Some(returns_binding) = binding_is_passthrough_or_unused(two.primary_bindings, two.primary_body)
  {
    if let Some((m, k)) = extract_prim_map_get_args(scrutinee) {
      if map_value_never_js_undefined(ctx.program, m)
        && let Some(tmp) = ctx.try_alloc_hoisted_temp("mv")
      {
        let m_js = emit_expr(m, ctx);
        let k_js = emit_expr(k, ctx);
        let then_js = if returns_binding {
          tmp.clone()
        } else {
          emit_expr(two.primary_body, ctx)
        };
        let else_js = emit_expr(two.secondary_body, ctx);
        return Some(format!(
          "((({tmp} = ({m_js}).get({k_js})) !== undefined) ? {then_js} : ({else_js}))"
        ));
      }
      if is_simple_pure_expr(m) && is_simple_pure_expr(k) {
        let m_js = emit_expr(m, ctx);
        let k_js = emit_expr(k, ctx);
        let then_js = if returns_binding {
          format!("({m_js}).get({k_js})")
        } else {
          emit_expr(two.primary_body, ctx)
        };
        let else_js = emit_expr(two.secondary_body, ctx);
        return Some(format!("(({m_js}).has({k_js}) ? {then_js} : ({else_js}))"));
      }
    }
    if let Some((xs, is_first)) = extract_list_first_or_last_arg(scrutinee)
      && is_simple_pure_expr(xs)
    {
      let xs_js = emit_expr(xs, ctx);
      let then_js = if returns_binding {
        if is_first {
          format!("({xs_js})[0]")
        } else {
          format!("({xs_js})[({xs_js}).length - 1]")
        }
      } else {
        emit_expr(two.primary_body, ctx)
      };
      let else_js = emit_expr(two.secondary_body, ctx);
      return Some(format!("(({xs_js}).length > 0 ? {then_js} : ({else_js}))"));
    }
    if matches!(scrutinee.kind, TypedExprKind::Local { .. })
      && concrete_nominal_type_id(ctx.program, &scrutinee.ty).as_deref() == Some("calcit.core/Option")
    {
      let opt_js = emit_expr(scrutinee, ctx);
      let then_js = if returns_binding {
        format!("({opt_js}).$0")
      } else {
        emit_expr(two.primary_body, ctx)
      };
      let else_js = emit_expr(two.secondary_body, ctx);
      return Some(format!("(({opt_js}).tag === \"some\" ? {then_js} : ({else_js}))"));
    }
  }

  if matches!(scrutinee.kind, TypedExprKind::Local { .. })
    && concrete_nominal_type_id(ctx.program, &scrutinee.ty).as_deref() == Some("calcit.core/Result")
    && let Some(two) = extract_two_variant_arms(arms, "ok", 1, "err", 1)
    && is_simple_non_block_expr(two.primary_body)
    && is_simple_non_block_expr(two.secondary_body)
    && let Some(ok_passthrough) = binding_is_passthrough_or_unused(two.primary_bindings, two.primary_body)
    && let Some(err_passthrough) = binding_is_passthrough_or_unused(two.secondary_bindings, two.secondary_body)
  {
    let res_js = emit_expr(scrutinee, ctx);
    let ok_js = if ok_passthrough {
      format!("({res_js}).$0")
    } else {
      emit_expr(two.primary_body, ctx)
    };
    let err_js = if err_passthrough {
      format!("({res_js}).$0")
    } else {
      emit_expr(two.secondary_body, ctx)
    };
    return Some(format!("(({res_js}).tag === \"ok\" ? {ok_js} : ({err_js}))"));
  }

  None
}

/// Bind a single optional parameter (handling `_`, `recur` collisions, and `let` vs `const`)
/// and emit a single tail expression to `target`.
#[allow(clippy::too_many_arguments)]
fn emit_single_binding_and_stmt_to_target(
  binding: Option<&TypedParam>,
  rhs_js: Option<&str>,
  body: &TypedExpr,
  target: StmtTarget<'_>,
  indent: usize,
  outer_bound: &HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  let pad = " ".repeat(indent);
  let prev_scope = ctx.in_scope.clone();
  let prev_renames = ctx.local_renames.clone();
  let mut arm_bound = outer_bound.clone();

  if let (Some(param), Some(rhs)) = (binding, rhs_js)
    && param.sym.as_ref() != "_"
  {
    let raw_name = mangle_local(param);
    let collides_recur = ctx.recur_params.as_ref().is_some_and(|rp| rp.contains_ident(&raw_name));
    let bind_name = if collides_recur {
      let fresh = ctx.fresh_tmp(&raw_name);
      ctx.local_renames.insert((param.sym.clone(), param.idx), fresh.clone());
      fresh
    } else {
      ctx.local_renames.remove(&(param.sym.clone(), param.idx));
      raw_name
    };
    let decl_kw = if expr_mutates_local(body, param) { "let" } else { "const" };
    let _ = writeln!(out, "{pad}{decl_kw} {bind_name} = {rhs};");
    arm_bound.insert(bind_name.clone());
    ctx.in_scope.insert(bind_name);
  }

  emit_stmt_to_target(body, target, indent, &mut arm_bound, ctx, out);
  ctx.in_scope = prev_scope;
  ctx.local_renames = prev_renames;
}

/// Bind a single optional parameter and emit a multi-expression lambda body to `target`.
#[allow(clippy::too_many_arguments)]
fn emit_single_binding_and_body_to_target(
  binding: Option<&TypedParam>,
  rhs_js: Option<&str>,
  body: &[TypedExpr],
  target: StmtTarget<'_>,
  indent: usize,
  outer_bound: &HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  let pad = " ".repeat(indent);
  let prev_scope = ctx.in_scope.clone();
  let prev_renames = ctx.local_renames.clone();
  let mut arm_bound = outer_bound.clone();

  if let (Some(param), Some(rhs)) = (binding, rhs_js)
    && param.sym.as_ref() != "_"
  {
    let raw_name = mangle_local(param);
    let collides_recur = ctx.recur_params.as_ref().is_some_and(|rp| rp.contains_ident(&raw_name));
    let bind_name = if collides_recur {
      let fresh = ctx.fresh_tmp(&raw_name);
      ctx.local_renames.insert((param.sym.clone(), param.idx), fresh.clone());
      fresh
    } else {
      ctx.local_renames.remove(&(param.sym.clone(), param.idx));
      raw_name
    };
    let decl_kw = if exprs_mutate_local(body, param) { "let" } else { "const" };
    let _ = writeln!(out, "{pad}{decl_kw} {bind_name} = {rhs};");
    arm_bound.insert(bind_name.clone());
    ctx.in_scope.insert(bind_name);
  }

  emit_body_to_target(body, target, indent, &mut arm_bound, ctx, out);
  ctx.in_scope = prev_scope;
  ctx.local_renames = prev_renames;
}

fn binding_shadows_ident(bindings: Option<&[TypedParam]>, ident: &str) -> bool {
  bindings.is_some_and(|bs| bs.iter().any(|b| b.sym.as_ref() != "_" && mangle_local(b) == ident))
}

/// Fast paths for `emit_match_stmt_to_target` on non-escaping `Option` / `Result` producers
/// and statically proven `Option` / `Result` scrutinees.
pub(super) fn try_emit_option_result_match_stmt_to_target(
  scrutinee: &TypedExpr,
  arms: &[TypedMatchArm],
  target: StmtTarget<'_>,
  indent: usize,
  outer_bound: &HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) -> bool {
  let pad = " ".repeat(indent);

  // 1. Non-escaping `(&map:get m k)` / `(get m k)` / `(.get m k)` on primitive-key Map.
  if let Some((m, k)) = extract_prim_map_get_args(scrutinee)
    && let Some(two) = extract_two_variant_arms(arms, "some", 1, "none", 0)
  {
    let m_js = emit_expr(m, ctx);
    let k_js = emit_expr(k, ctx);
    if map_value_never_js_undefined(ctx.program, m) {
      let val_tmp = ctx.fresh_tmp("mv");
      let _ = writeln!(out, "{pad}const {val_tmp} = ({m_js}).get({k_js});");
      let _ = writeln!(out, "{pad}if ({val_tmp} !== undefined) {{");
      emit_single_binding_and_stmt_to_target(
        two.primary_bindings.and_then(|bs| bs.first()),
        Some(&val_tmp),
        two.primary_body,
        target,
        indent + 2,
        outer_bound,
        ctx,
        out,
      );
      let _ = writeln!(out, "{pad}}} else {{");
      let mut none_bound = outer_bound.clone();
      emit_stmt_to_target(two.secondary_body, target, indent + 2, &mut none_bound, ctx, out);
      let _ = writeln!(out, "{pad}}}");
      return true;
    }
    let m_ref = if matches!(m.kind, TypedExprKind::Local { .. }) && !binding_shadows_ident(two.primary_bindings, &m_js) {
      m_js
    } else {
      let tmp = ctx.fresh_tmp("map");
      let _ = writeln!(out, "{pad}const {tmp} = {m_js};");
      tmp
    };
    let k_ref = if is_simple_pure_expr(k) && !binding_shadows_ident(two.primary_bindings, &k_js) {
      k_js
    } else {
      let tmp = ctx.fresh_tmp("key");
      let _ = writeln!(out, "{pad}const {tmp} = {k_js};");
      tmp
    };
    let val_rhs = format!("({m_ref}).get({k_ref})");
    let _ = writeln!(out, "{pad}if (({m_ref}).has({k_ref})) {{");
    emit_single_binding_and_stmt_to_target(
      two.primary_bindings.and_then(|bs| bs.first()),
      Some(&val_rhs),
      two.primary_body,
      target,
      indent + 2,
      outer_bound,
      ctx,
      out,
    );
    let _ = writeln!(out, "{pad}}} else {{");
    let mut none_bound = outer_bound.clone();
    emit_stmt_to_target(two.secondary_body, target, indent + 2, &mut none_bound, ctx, out);
    let _ = writeln!(out, "{pad}}}");
    return true;
  }

  // 2. Non-escaping `first` / `last` on a List.
  if let Some((xs, is_first)) = extract_list_first_or_last_arg(scrutinee)
    && let Some(two) = extract_two_variant_arms(arms, "some", 1, "none", 0)
  {
    let xs_js = emit_expr(xs, ctx);
    let xs_ref = if matches!(xs.kind, TypedExprKind::Local { .. }) && !binding_shadows_ident(two.primary_bindings, &xs_js) {
      xs_js
    } else {
      let tmp = ctx.fresh_tmp("list");
      let _ = writeln!(out, "{pad}const {tmp} = {xs_js};");
      tmp
    };
    let elem_rhs = if is_first {
      format!("({xs_ref})[0]")
    } else {
      format!("({xs_ref})[({xs_ref}).length - 1]")
    };
    let _ = writeln!(out, "{pad}if (({xs_ref}).length > 0) {{");
    emit_single_binding_and_stmt_to_target(
      two.primary_bindings.and_then(|bs| bs.first()),
      Some(&elem_rhs),
      two.primary_body,
      target,
      indent + 2,
      outer_bound,
      ctx,
      out,
    );
    let _ = writeln!(out, "{pad}}} else {{");
    let mut none_bound = outer_bound.clone();
    emit_stmt_to_target(two.secondary_body, target, indent + 2, &mut none_bound, ctx, out);
    let _ = writeln!(out, "{pad}}}");
    return true;
  }

  // 3. Non-escaping direct Option / Result constructor in scrutinee position.
  let direct_ctor: Option<(&str, &str, Option<&TypedExpr>)> = match &scrutinee.kind {
    TypedExprKind::EnumConstruct {
      enum_def,
      variant,
      payloads,
      ..
    } => {
      let id = enum_def.as_ref().map(|e| enum_id(e, None, None));
      match (id.as_deref(), variant.ref_str(), payloads.as_slice()) {
        (Some("calcit.core/Option"), "some", [p]) => Some(("calcit.core/Option", "some", Some(p))),
        (Some("calcit.core/Option"), "none", []) => Some(("calcit.core/Option", "none", None)),
        (Some("calcit.core/Result"), "ok", [p]) => Some(("calcit.core/Result", "ok", Some(p))),
        (Some("calcit.core/Result"), "err", [p]) => Some(("calcit.core/Result", "err", Some(p))),
        _ => None,
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS => match (callee_def.as_ref(), args.as_slice()) {
      ("Some", [p]) => Some(("calcit.core/Option", "some", Some(p))),
      ("Ok", [p]) => Some(("calcit.core/Result", "ok", Some(p))),
      ("Err", [p]) => Some(("calcit.core/Result", "err", Some(p))),
      _ => None,
    },
    _ => None,
  };
  if let Some((type_id, tag, payload_opt)) = direct_ctor {
    let matched = if type_id == "calcit.core/Option" {
      extract_two_variant_arms(arms, "some", 1, "none", 0).map(|two| {
        if tag == "some" {
          (two.primary_bindings.and_then(|bs| bs.first()), two.primary_body)
        } else {
          (None, two.secondary_body)
        }
      })
    } else {
      extract_two_variant_arms(arms, "ok", 1, "err", 1).map(|two| {
        if tag == "ok" {
          (two.primary_bindings.and_then(|bs| bs.first()), two.primary_body)
        } else {
          (two.secondary_bindings.and_then(|bs| bs.first()), two.secondary_body)
        }
      })
    };
    if let Some((binding, body)) = matched {
      let payload_js = payload_opt.map(|p| emit_expr(p, ctx));
      let rhs_in_block = match (binding, payload_js) {
        (Some(param), Some(p_js)) if param.sym.as_ref() != "_" => {
          // Evaluate payload in the outer scope before opening the shadowing block so
          // referencing an outer binding of the same name never triggers a JS TDZ error.
          let tmp = ctx.fresh_tmp("val");
          let _ = writeln!(out, "{pad}const {tmp} = {p_js};");
          Some(tmp)
        }
        (_, Some(p_js)) => {
          // Payload still evaluated for side effects even if discarded by wildcard/underscore.
          let _ = writeln!(out, "{pad}{p_js};");
          None
        }
        (_, None) => None,
      };
      let _ = writeln!(out, "{pad}{{");
      emit_single_binding_and_stmt_to_target(binding, rhs_in_block.as_deref(), body, target, indent + 2, outer_bound, ctx, out);
      let _ = writeln!(out, "{pad}}}");
      return true;
    }
  }

  // 4. Statically proven exhaustive `Option` or `Result` match -> direct `if/else`
  //    without `switch`, `fields.length` checks, `break`, or dead non-exhaustive `throw`.
  let nominal_ty = concrete_nominal_type_id(ctx.program, &scrutinee.ty);
  if let Some(type_id) = nominal_ty.as_deref()
    && matches!(type_id, "calcit.core/Option" | "calcit.core/Result")
  {
    let (primary_tag, primary_arity, secondary_tag, secondary_arity) = if type_id == "calcit.core/Option" {
      ("some", 1, "none", 0)
    } else {
      ("ok", 1, "err", 1)
    };
    if let Some(two) = extract_two_variant_arms(arms, primary_tag, primary_arity, secondary_tag, secondary_arity) {
      let scrut_js = emit_expr(scrutinee, ctx);
      let can_reuse_local = matches!(scrutinee.kind, TypedExprKind::Local { .. })
        && !binding_shadows_ident(two.primary_bindings, &scrut_js)
        && !binding_shadows_ident(two.secondary_bindings, &scrut_js);
      let scrut_ref = if can_reuse_local {
        scrut_js
      } else {
        let tmp = ctx.fresh_tmp("match");
        let _ = writeln!(out, "{pad}const {tmp} = {scrut_js};");
        tmp
      };
      let primary_rhs = format!("({scrut_ref}).$0");
      let secondary_rhs = (secondary_arity == 1).then(|| format!("({scrut_ref}).$0"));
      let _ = writeln!(out, "{pad}if (({scrut_ref}).tag === \"{primary_tag}\") {{");
      emit_single_binding_and_stmt_to_target(
        two.primary_bindings.and_then(|bs| bs.first()),
        Some(&primary_rhs),
        two.primary_body,
        target,
        indent + 2,
        outer_bound,
        ctx,
        out,
      );
      let _ = writeln!(out, "{pad}}} else {{");
      emit_single_binding_and_stmt_to_target(
        two.secondary_bindings.and_then(|bs| bs.first()),
        secondary_rhs.as_deref(),
        two.secondary_body,
        target,
        indent + 2,
        outer_bound,
        ctx,
        out,
      );
      let _ = writeln!(out, "{pad}}}");
      return true;
    }
  }

  false
}

/// Extract `(is_option, op_name, receiver, op_args)` for built-in `Option`/`Result` combinator calls
/// (both dot-methods without custom `defimpl` overrides and `calcit.core` direct calls).
pub(super) fn extract_option_result_combinator<'a>(
  expr: &'a TypedExpr,
  ctx: &EmitContext<'_>,
) -> Option<(bool, &'a str, &'a TypedExpr, &'a [TypedExpr])> {
  match &expr.kind {
    TypedExprKind::CallMethod { receiver, method, args } => {
      let type_id = concrete_nominal_type_id(ctx.program, &receiver.ty)?;
      if !matches!(ctx.devirt.resolve_nominal_method(&type_id, method), DevirtResolution::NotFound) {
        return None;
      }
      match type_id.as_str() {
        "calcit.core/Option" => Some((true, method.as_ref(), receiver, args.as_slice())),
        "calcit.core/Result" => Some((false, method.as_ref(), receiver, args.as_slice())),
        _ => None,
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && !args.is_empty() => {
      if let Some(op) = callee_def.strip_prefix("option:") {
        Some((true, op, &args[0], &args[1..]))
      } else if let Some(op) = callee_def.strip_prefix("result:") {
        Some((false, op, &args[0], &args[1..]))
      } else if matches!(callee_def.as_ref(), "foldl" | "fold")
        && concrete_nominal_type_id(ctx.program, &args[0].ty).as_deref() == Some("calcit.core/Option")
      {
        Some((true, callee_def.as_ref(), &args[0], &args[1..]))
      } else {
        None
      }
    }
    _ => None,
  }
}

/// Lower statement-position `Option` / `Result` combinators (including chained `.map` + `.unwrap-or-else`
/// / `.unwrap-or`) directly to `if/else` statements without intermediate closures or `$some` boxes.
pub(super) fn try_emit_option_result_combinator_stmt_to_target(
  expr: &TypedExpr,
  target: StmtTarget<'_>,
  indent: usize,
  outer_bound: &HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) -> bool {
  let Some((is_option, op, receiver, args)) = extract_option_result_combinator(expr, ctx) else {
    return false;
  };
  let pad = " ".repeat(indent);

  if is_option {
    // Fused `(.unwrap-or-else (.map inner_opt (fn (x) ...)) (fn () ...))`
    // and `(.unwrap-or (.map inner_opt (fn (x) ...)) pure_fallback)`.
    if matches!(op, "unwrap-or-else" | "unwrap-or")
      && args.len() == 1
      && let Some((true, "map", inner_opt, [map_fn_expr])) = extract_option_result_combinator(receiver, ctx)
      && let TypedExprKind::Lambda(map_fn) = &map_fn_expr.kind
      && is_inlineable_lambda(map_fn, 1)
    {
      let fallback_plan = if op == "unwrap-or-else" {
        if let TypedExprKind::Lambda(else_fn) = &args[0].kind
          && is_inlineable_lambda(else_fn, 0)
        {
          Some(Ok(else_fn))
        } else {
          None
        }
      } else if is_simple_pure_expr(&args[0]) {
        Some(Err(&args[0]))
      } else {
        None
      };
      if let Some(plan) = fallback_plan {
        let opt_js = emit_expr(inner_opt, ctx);
        let opt_ref = if matches!(inner_opt.kind, TypedExprKind::Local { .. }) && !binding_shadows_ident(Some(&map_fn.params), &opt_js)
        {
          opt_js
        } else {
          let tmp = ctx.fresh_tmp("opt");
          let _ = writeln!(out, "{pad}const {tmp} = {opt_js};");
          tmp
        };
        let payload_rhs = format!("({opt_ref}).$0");
        let _ = writeln!(out, "{pad}if (({opt_ref}).tag === \"some\") {{");
        emit_single_binding_and_body_to_target(
          map_fn.params.first(),
          Some(&payload_rhs),
          &map_fn.body,
          target,
          indent + 2,
          outer_bound,
          ctx,
          out,
        );
        let _ = writeln!(out, "{pad}}} else {{");
        let mut else_bound = outer_bound.clone();
        match plan {
          Ok(else_fn) => emit_body_to_target(&else_fn.body, target, indent + 2, &mut else_bound, ctx, out),
          Err(fb_expr) => emit_stmt_to_target(fb_expr, target, indent + 2, &mut else_bound, ctx, out),
        }
        let _ = writeln!(out, "{pad}}}");
        return true;
      }
    }

    match (op, args) {
      ("unwrap-or", [fb_expr]) => {
        if is_simple_pure_expr(fb_expr) {
          if let Some((m, k)) = extract_prim_map_get_args(receiver)
            && map_value_never_js_undefined(ctx.program, m)
          {
            let m_js = emit_expr(m, ctx);
            let k_js = emit_expr(k, ctx);
            let fb_js = emit_expr(fb_expr, ctx);
            let val_tmp = ctx.fresh_tmp("mv");
            let _ = writeln!(out, "{pad}const {val_tmp} = ({m_js}).get({k_js});");
            emit_leaf_to_target(&format!("({val_tmp} !== undefined ? {val_tmp} : ({fb_js}))"), target, indent, out);
            return true;
          }
          if let Some((xs, idx)) = extract_list_get_args(receiver) {
            let xs_js = emit_expr(xs, ctx);
            let xs_ref = if is_simple_pure_expr(xs) {
              xs_js
            } else {
              let tmp = ctx.fresh_tmp("lx");
              let _ = writeln!(out, "{pad}const {tmp} = {xs_js};");
              tmp
            };
            let idx_js = emit_expr(idx, ctx);
            let idx_ref = if is_simple_pure_expr(idx) {
              idx_js
            } else {
              let tmp = ctx.fresh_tmp("li");
              let _ = writeln!(out, "{pad}const {tmp} = {idx_js};");
              tmp
            };
            let fb_js = emit_expr(fb_expr, ctx);
            let leaf = if expr_int_abs_bound(idx, ctx).is_some() {
              format!("((({idx_ref}) >= 0 && ({idx_ref}) < ({xs_ref}).length) ? ({xs_ref})[{idx_ref}] : ({fb_js}))")
            } else {
              format!(
                "(Number.isInteger({idx_ref}) ? ((({idx_ref}) >= 0 && ({idx_ref}) < ({xs_ref}).length) ? ({xs_ref})[{idx_ref}] : ({fb_js})) : $listGetOr({xs_ref}, {idx_ref}, {fb_js}))"
              )
            };
            emit_leaf_to_target(&leaf, target, indent, out);
            return true;
          }
          if let Some((buf, idx)) = extract_buffer_get_args(receiver) {
            let buf_js = emit_expr(buf, ctx);
            let buf_ref = if is_simple_pure_expr(buf) {
              buf_js
            } else {
              let tmp = ctx.fresh_tmp("lx");
              let _ = writeln!(out, "{pad}const {tmp} = {buf_js};");
              tmp
            };
            let idx_js = emit_expr(idx, ctx);
            let idx_ref = if is_simple_pure_expr(idx) {
              idx_js
            } else {
              let tmp = ctx.fresh_tmp("li");
              let _ = writeln!(out, "{pad}const {tmp} = {idx_js};");
              tmp
            };
            let fb_js = emit_expr(fb_expr, ctx);
            let leaf = if expr_int_abs_bound(idx, ctx).is_some() {
              format!("((({idx_ref}) >= 0 && ({idx_ref}) < ({buf_ref}).length) ? ({buf_ref})[{idx_ref}] : ({fb_js}))")
            } else {
              format!(
                "((Number.isInteger({idx_ref}) && ({idx_ref}) >= 0 && ({idx_ref}) < ({buf_ref}).length) ? ({buf_ref})[{idx_ref}] : ({fb_js}))"
              )
            };
            emit_leaf_to_target(&leaf, target, indent, out);
            return true;
          }
        }
      }
      ("unwrap-or-else", [f_expr]) => {
        if let TypedExprKind::Lambda(f) = &f_expr.kind
          && is_inlineable_lambda(f, 0)
        {
          if let Some((m, k)) = extract_prim_map_get_args(receiver) {
            let m_js = emit_expr(m, ctx);
            let k_js = emit_expr(k, ctx);
            if map_value_never_js_undefined(ctx.program, m) {
              let val_tmp = ctx.fresh_tmp("mv");
              let _ = writeln!(out, "{pad}const {val_tmp} = ({m_js}).get({k_js});");
              let _ = writeln!(out, "{pad}if ({val_tmp} !== undefined) {{");
              emit_leaf_to_target(&val_tmp, target, indent + 2, out);
              let _ = writeln!(out, "{pad}}} else {{");
              let mut else_bound = outer_bound.clone();
              emit_body_to_target(&f.body, target, indent + 2, &mut else_bound, ctx, out);
              let _ = writeln!(out, "{pad}}}");
              return true;
            }
            let m_ref = if matches!(m.kind, TypedExprKind::Local { .. }) {
              m_js
            } else {
              let tmp = ctx.fresh_tmp("map");
              let _ = writeln!(out, "{pad}const {tmp} = {m_js};");
              tmp
            };
            let k_ref = if is_simple_pure_expr(k) {
              k_js
            } else {
              let tmp = ctx.fresh_tmp("key");
              let _ = writeln!(out, "{pad}const {tmp} = {k_js};");
              tmp
            };
            let _ = writeln!(out, "{pad}if (({m_ref}).has({k_ref})) {{");
            emit_leaf_to_target(&format!("({m_ref}).get({k_ref})"), target, indent + 2, out);
            let _ = writeln!(out, "{pad}}} else {{");
            let mut else_bound = outer_bound.clone();
            emit_body_to_target(&f.body, target, indent + 2, &mut else_bound, ctx, out);
            let _ = writeln!(out, "{pad}}}");
            return true;
          }
          let opt_js = emit_expr(receiver, ctx);
          let opt_ref = if matches!(receiver.kind, TypedExprKind::Local { .. }) {
            opt_js
          } else {
            let tmp = ctx.fresh_tmp("opt");
            let _ = writeln!(out, "{pad}const {tmp} = {opt_js};");
            tmp
          };
          let _ = writeln!(out, "{pad}if (({opt_ref}).tag === \"some\") {{");
          emit_leaf_to_target(&format!("({opt_ref}).$0"), target, indent + 2, out);
          let _ = writeln!(out, "{pad}}} else {{");
          let mut else_bound = outer_bound.clone();
          emit_body_to_target(&f.body, target, indent + 2, &mut else_bound, ctx, out);
          let _ = writeln!(out, "{pad}}}");
          return true;
        }
      }
      ("or-else", [f_expr]) => {
        if let TypedExprKind::Lambda(f) = &f_expr.kind
          && is_inlineable_lambda(f, 0)
        {
          let opt_js = emit_expr(receiver, ctx);
          let opt_ref = if matches!(receiver.kind, TypedExprKind::Local { .. }) {
            opt_js
          } else {
            let tmp = ctx.fresh_tmp("opt");
            let _ = writeln!(out, "{pad}const {tmp} = {opt_js};");
            tmp
          };
          let _ = writeln!(out, "{pad}if (({opt_ref}).tag === \"some\") {{");
          emit_leaf_to_target(&opt_ref, target, indent + 2, out);
          let _ = writeln!(out, "{pad}}} else {{");
          let mut else_bound = outer_bound.clone();
          emit_body_to_target(&f.body, target, indent + 2, &mut else_bound, ctx, out);
          let _ = writeln!(out, "{pad}}}");
          return true;
        }
      }
      ("and-then", [f_expr]) => {
        if let TypedExprKind::Lambda(f) = &f_expr.kind
          && is_inlineable_lambda(f, 1)
        {
          let opt_js = emit_expr(receiver, ctx);
          let opt_ref = if matches!(receiver.kind, TypedExprKind::Local { .. }) && !binding_shadows_ident(Some(&f.params), &opt_js) {
            opt_js
          } else {
            let tmp = ctx.fresh_tmp("opt");
            let _ = writeln!(out, "{pad}const {tmp} = {opt_js};");
            tmp
          };
          let payload_rhs = format!("({opt_ref}).$0");
          let _ = writeln!(out, "{pad}if (({opt_ref}).tag === \"some\") {{");
          emit_single_binding_and_body_to_target(
            f.params.first(),
            Some(&payload_rhs),
            &f.body,
            target,
            indent + 2,
            outer_bound,
            ctx,
            out,
          );
          let _ = writeln!(out, "{pad}}} else {{");
          emit_leaf_to_target("$none", target, indent + 2, out);
          let _ = writeln!(out, "{pad}}}");
          return true;
        }
      }
      ("map", [f_expr]) => {
        if let Some((f, body_expr)) = extract_simple_inline_lambda(f_expr, 1) {
          let opt_js = emit_expr(receiver, ctx);
          let opt_ref = if matches!(receiver.kind, TypedExprKind::Local { .. }) && !binding_shadows_ident(Some(&f.params), &opt_js) {
            opt_js
          } else {
            let tmp = ctx.fresh_tmp("opt");
            let _ = writeln!(out, "{pad}const {tmp} = {opt_js};");
            tmp
          };
          let payload_rhs = format!("({opt_ref}).$0");
          let _ = writeln!(out, "{pad}if (({opt_ref}).tag === \"some\") {{");
          let prev_scope = ctx.in_scope.clone();
          let prev_renames = ctx.local_renames.clone();
          if let Some(param) = f.params.first()
            && param.sym.as_ref() != "_"
          {
            let raw_name = mangle_local(param);
            let collides_recur = ctx.recur_params.as_ref().is_some_and(|rp| rp.contains_ident(&raw_name));
            let bind_name = if collides_recur {
              let fresh = ctx.fresh_tmp(&raw_name);
              ctx.local_renames.insert((param.sym.clone(), param.idx), fresh.clone());
              fresh
            } else {
              ctx.local_renames.remove(&(param.sym.clone(), param.idx));
              raw_name
            };
            let _ = writeln!(out, "{pad}  const {bind_name} = {payload_rhs};");
            ctx.in_scope.insert(bind_name);
          }
          let body_js = emit_expr(body_expr, ctx);
          emit_leaf_to_target(&format!("$some({body_js})"), target, indent + 2, out);
          ctx.in_scope = prev_scope;
          ctx.local_renames = prev_renames;
          let _ = writeln!(out, "{pad}}} else {{");
          emit_leaf_to_target("$none", target, indent + 2, out);
          let _ = writeln!(out, "{pad}}}");
          return true;
        }
      }
      ("fold", [on_none_expr, on_some_expr])
        if matches!(&on_none_expr.kind, TypedExprKind::Lambda(on_none) if is_inlineable_lambda(on_none, 0))
          && matches!(&on_some_expr.kind, TypedExprKind::Lambda(on_some) if is_inlineable_lambda(on_some, 1)) =>
      {
        let (TypedExprKind::Lambda(on_none), TypedExprKind::Lambda(on_some)) = (&on_none_expr.kind, &on_some_expr.kind) else {
          unreachable!();
        };
        let opt_js = emit_expr(receiver, ctx);
        let opt_ref = if matches!(receiver.kind, TypedExprKind::Local { .. }) && !binding_shadows_ident(Some(&on_some.params), &opt_js)
        {
          opt_js
        } else {
          let tmp = ctx.fresh_tmp("opt");
          let _ = writeln!(out, "{pad}const {tmp} = {opt_js};");
          tmp
        };
        let payload_rhs = format!("({opt_ref}).$0");
        let _ = writeln!(out, "{pad}if (({opt_ref}).tag === \"some\") {{");
        emit_single_binding_and_body_to_target(
          on_some.params.first(),
          Some(&payload_rhs),
          &on_some.body,
          target,
          indent + 2,
          outer_bound,
          ctx,
          out,
        );
        let _ = writeln!(out, "{pad}}} else {{");
        let mut none_bound = outer_bound.clone();
        emit_body_to_target(&on_none.body, target, indent + 2, &mut none_bound, ctx, out);
        let _ = writeln!(out, "{pad}}}");
        return true;
      }
      ("foldl" | "fold", [init_expr, f_expr]) if matches!(&f_expr.kind, TypedExprKind::Lambda(f) if is_inlineable_lambda(f, 2)) => {
        let TypedExprKind::Lambda(f) = &f_expr.kind else {
          unreachable!();
        };
        let opt_js = emit_expr(receiver, ctx);
        let opt_ref = if matches!(receiver.kind, TypedExprKind::Local { .. }) && !binding_shadows_ident(Some(&f.params), &opt_js) {
          opt_js
        } else {
          let tmp = ctx.fresh_tmp("opt");
          let _ = writeln!(out, "{pad}const {tmp} = {opt_js};");
          tmp
        };
        let init_ref = match &init_expr.kind {
          TypedExprKind::Literal(_) => emit_expr(init_expr, ctx),
          TypedExprKind::Local { .. } => {
            let init_js = emit_expr(init_expr, ctx);
            if !binding_shadows_ident(Some(&f.params), &init_js) {
              init_js
            } else {
              let tmp = ctx.fresh_tmp("acc");
              let _ = writeln!(out, "{pad}const {tmp} = {init_js};");
              tmp
            }
          }
          _ => emit_inline_hof_operand(init_expr, "acc", indent, outer_bound, ctx, out),
        };
        let _ = writeln!(out, "{pad}if (({opt_ref}).tag === \"some\") {{");
        let prev_scope = ctx.in_scope.clone();
        let prev_renames = ctx.local_renames.clone();
        let mut some_bound = outer_bound.clone();
        let mut seen_params = HashSet::with_capacity(2);
        if let Some(acc_param) = f.params.first() {
          bind_inline_callback_param(
            acc_param,
            &init_ref,
            &f.body,
            indent + 2,
            &mut some_bound,
            &mut seen_params,
            ctx,
            out,
          );
        }
        if let Some(item_param) = f.params.get(1) {
          let payload_rhs = format!("({opt_ref}).$0");
          bind_inline_callback_param(
            item_param,
            &payload_rhs,
            &f.body,
            indent + 2,
            &mut some_bound,
            &mut seen_params,
            ctx,
            out,
          );
        }
        emit_body_to_target(&f.body, target, indent + 2, &mut some_bound, ctx, out);
        ctx.in_scope = prev_scope;
        ctx.local_renames = prev_renames;
        let _ = writeln!(out, "{pad}}} else {{");
        emit_leaf_to_target(&init_ref, target, indent + 2, out);
        let _ = writeln!(out, "{pad}}}");
        return true;
      }
      _ => {}
    }
  } else {
    // Result combinators
    match (op, args) {
      ("unwrap-or-else", [f_expr]) => {
        if let TypedExprKind::Lambda(f) = &f_expr.kind
          && is_inlineable_lambda(f, 1)
        {
          let res_js = emit_expr(receiver, ctx);
          let res_ref = if matches!(receiver.kind, TypedExprKind::Local { .. }) && !binding_shadows_ident(Some(&f.params), &res_js) {
            res_js
          } else {
            let tmp = ctx.fresh_tmp("res");
            let _ = writeln!(out, "{pad}const {tmp} = {res_js};");
            tmp
          };
          let err_rhs = format!("({res_ref}).$0");
          let _ = writeln!(out, "{pad}if (({res_ref}).tag === \"ok\") {{");
          emit_leaf_to_target(&format!("({res_ref}).$0"), target, indent + 2, out);
          let _ = writeln!(out, "{pad}}} else {{");
          emit_single_binding_and_body_to_target(f.params.first(), Some(&err_rhs), &f.body, target, indent + 2, outer_bound, ctx, out);
          let _ = writeln!(out, "{pad}}}");
          return true;
        }
      }
      ("and-then", [f_expr]) => {
        if let TypedExprKind::Lambda(f) = &f_expr.kind
          && is_inlineable_lambda(f, 1)
        {
          let res_js = emit_expr(receiver, ctx);
          let res_ref = if matches!(receiver.kind, TypedExprKind::Local { .. }) && !binding_shadows_ident(Some(&f.params), &res_js) {
            res_js
          } else {
            let tmp = ctx.fresh_tmp("res");
            let _ = writeln!(out, "{pad}const {tmp} = {res_js};");
            tmp
          };
          let ok_rhs = format!("({res_ref}).$0");
          let _ = writeln!(out, "{pad}if (({res_ref}).tag === \"ok\") {{");
          emit_single_binding_and_body_to_target(f.params.first(), Some(&ok_rhs), &f.body, target, indent + 2, outer_bound, ctx, out);
          let _ = writeln!(out, "{pad}}} else {{");
          emit_leaf_to_target(&res_ref, target, indent + 2, out);
          let _ = writeln!(out, "{pad}}}");
          return true;
        }
      }
      ("fold", [on_err_expr, on_ok_expr]) => {
        if let TypedExprKind::Lambda(on_err) = &on_err_expr.kind
          && let TypedExprKind::Lambda(on_ok) = &on_ok_expr.kind
          && is_inlineable_lambda(on_err, 1)
          && is_inlineable_lambda(on_ok, 1)
        {
          let res_js = emit_expr(receiver, ctx);
          let res_ref = if matches!(receiver.kind, TypedExprKind::Local { .. })
            && !binding_shadows_ident(Some(&on_ok.params), &res_js)
            && !binding_shadows_ident(Some(&on_err.params), &res_js)
          {
            res_js
          } else {
            let tmp = ctx.fresh_tmp("res");
            let _ = writeln!(out, "{pad}const {tmp} = {res_js};");
            tmp
          };
          let field_rhs = format!("({res_ref}).$0");
          let _ = writeln!(out, "{pad}if (({res_ref}).tag === \"ok\") {{");
          emit_single_binding_and_body_to_target(
            on_ok.params.first(),
            Some(&field_rhs),
            &on_ok.body,
            target,
            indent + 2,
            outer_bound,
            ctx,
            out,
          );
          let _ = writeln!(out, "{pad}}} else {{");
          emit_single_binding_and_body_to_target(
            on_err.params.first(),
            Some(&field_rhs),
            &on_err.body,
            target,
            indent + 2,
            outer_bound,
            ctx,
            out,
          );
          let _ = writeln!(out, "{pad}}}");
          return true;
        }
      }
      _ => {}
    }
  }

  false
}

enum InlineListHof<'a> {
  Filter {
    list: &'a TypedExpr,
    func: &'a TypedFn,
  },
  Map {
    list: &'a TypedExpr,
    func: &'a TypedFn,
  },
  Foldl {
    list: &'a TypedExpr,
    init: &'a TypedExpr,
    func: &'a TypedFn,
  },
  Each {
    list: &'a TypedExpr,
    func: &'a TypedFn,
  },
}

fn is_static_list_type(ty: &std::sync::Arc<CalcitTypeAnnotation>) -> bool {
  matches!(
    CalcitTypeAnnotation::expand_schema_alias(ty).as_ref(),
    CalcitTypeAnnotation::List(_)
  )
}

fn extract_inline_list_hof<'a>(expr: &'a TypedExpr, ctx: &EmitContext<'_>) -> Option<InlineListHof<'a>> {
  match &expr.kind {
    TypedExprKind::CallMethod { receiver, method, args } if is_static_list_type(&receiver.ty) => {
      match (method.as_ref(), args.as_slice()) {
        ("filter", [f_expr]) => {
          let TypedExprKind::Lambda(f) = &f_expr.kind else {
            return None;
          };
          is_inlineable_lambda(f, 1).then_some(InlineListHof::Filter { list: receiver, func: f })
        }
        ("map", [f_expr]) => {
          let TypedExprKind::Lambda(f) = &f_expr.kind else {
            return None;
          };
          is_inlineable_lambda(f, 1).then_some(InlineListHof::Map { list: receiver, func: f })
        }
        ("fold" | "foldl" | "reduce", [init_expr, f_expr]) => {
          let TypedExprKind::Lambda(f) = &f_expr.kind else {
            return None;
          };
          is_inlineable_lambda(f, 2).then_some(InlineListHof::Foldl {
            list: receiver,
            init: init_expr,
            func: f,
          })
        }
        ("each", [f_expr]) => {
          let TypedExprKind::Lambda(f) = &f_expr.kind else {
            return None;
          };
          is_inlineable_lambda(f, 1).then_some(InlineListHof::Each { list: receiver, func: f })
        }
        _ => None,
      }
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if matches!(callee_ns.as_ref(), CORE_NS | "calcit.internal")
      && !ctx.program.modules.get(callee_ns).is_some_and(|m| m.defs.contains_key(callee_def)) =>
    {
      match (callee_def.as_ref(), args.as_slice()) {
        ("filter" | "&list:filter", [list_expr, f_expr]) if is_static_list_type(&list_expr.ty) => {
          let TypedExprKind::Lambda(f) = &f_expr.kind else {
            return None;
          };
          is_inlineable_lambda(f, 1).then_some(InlineListHof::Filter { list: list_expr, func: f })
        }
        ("map" | "&list:map", [list_expr, f_expr]) if is_static_list_type(&list_expr.ty) => {
          let TypedExprKind::Lambda(f) = &f_expr.kind else {
            return None;
          };
          is_inlineable_lambda(f, 1).then_some(InlineListHof::Map { list: list_expr, func: f })
        }
        ("fold" | "foldl" | "reduce", [list_expr, init_expr, f_expr]) if is_static_list_type(&list_expr.ty) => {
          let TypedExprKind::Lambda(f) = &f_expr.kind else {
            return None;
          };
          is_inlineable_lambda(f, 2).then_some(InlineListHof::Foldl {
            list: list_expr,
            init: init_expr,
            func: f,
          })
        }
        ("each" | "&iter-list-each", [list_expr, f_expr]) if is_static_list_type(&list_expr.ty) => {
          let TypedExprKind::Lambda(f) = &f_expr.kind else {
            return None;
          };
          is_inlineable_lambda(f, 1).then_some(InlineListHof::Each { list: list_expr, func: f })
        }
        _ => None,
      }
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeListFoldl,
      args,
    } => match args.as_slice() {
      [list_expr, init_expr, f_expr] if is_static_list_type(&list_expr.ty) => {
        let TypedExprKind::Lambda(f) = &f_expr.kind else {
          return None;
        };
        is_inlineable_lambda(f, 2).then_some(InlineListHof::Foldl {
          list: list_expr,
          init: init_expr,
          func: f,
        })
      }
      _ => None,
    },
    _ => None,
  }
}

/// Returns `true` when emitting `expr` as statement(s) into a `let` destination variable
/// eliminates an IIFE closure (`let`/`do`/`match`/`loop`), a runtime HOF + callback closure
/// (`List` `.filter`/`.map`/`.fold`), or a helper call (`Map<K, Nil>` `.unwrap-or`).
pub(super) fn should_emit_init_as_stmt(expr: &TypedExpr, ctx: &EmitContext<'_>) -> bool {
  if expr_has_await_js(expr) || expr_has_recur(expr) {
    return false;
  }
  should_emit_init_as_stmt_inner(expr, ctx)
}

fn should_emit_init_as_stmt_inner(expr: &TypedExpr, ctx: &EmitContext<'_>) -> bool {
  if extract_inline_loop_call(expr).is_some() || extract_inline_list_hof(expr, ctx).is_some() {
    return true;
  }
  if let Some((true, "unwrap-or", opt, [fb])) = extract_option_result_combinator(expr, ctx)
    && is_simple_pure_expr(fb)
  {
    if let Some((m, _)) = extract_prim_map_get_args(opt)
      && map_value_never_js_undefined(ctx.program, m)
    {
      return true;
    }
    if let Some((xs, idx)) = extract_list_get_args(opt)
      && (!is_simple_pure_expr(xs) || !is_simple_pure_expr(idx))
    {
      return true;
    }
    if let Some((buf, idx)) = extract_buffer_get_args(opt)
      && (!is_simple_pure_expr(buf) || !is_simple_pure_expr(idx))
    {
      return true;
    }
  }
  if let Some((true, "foldl" | "fold", _, [_, f_expr])) = extract_option_result_combinator(expr, ctx)
    && let TypedExprKind::Lambda(f) = &f_expr.kind
    && is_inlineable_lambda(f, 2)
  {
    return true;
  }
  match &expr.kind {
    TypedExprKind::Let { .. } | TypedExprKind::Do(_) => true,
    TypedExprKind::Match { scrutinee, arms, .. } => !can_inline_option_result_match_expr(scrutinee, arms, ctx),
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => should_emit_init_as_stmt_inner(then_branch, ctx) || should_emit_init_as_stmt_inner(else_branch, ctx),
    _ => false,
  }
}

#[allow(clippy::too_many_arguments)]
fn bind_inline_callback_param(
  param: &TypedParam,
  rhs_js: &str,
  body: &[TypedExpr],
  indent: usize,
  inner_bound: &mut HashSet<String>,
  seen_params: &mut HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) {
  if param.sym.as_ref() == "_" {
    return;
  }
  let pad = " ".repeat(indent);
  let raw_name = mangle_local(param);
  let top_level_collision = ctx
    .program
    .modules
    .get(&ctx.current_ns)
    .is_some_and(|m| m.defs.keys().any(|d| mangle_ident(d) == raw_name))
    || raw_name.contains("__");
  let collides_recur = ctx.recur_params.as_ref().is_some_and(|rp| rp.contains_ident(&raw_name));
  let bind_name = if inner_bound.contains(&raw_name)
    || ctx.in_scope.contains(&raw_name)
    || top_level_collision
    || collides_recur
    || !seen_params.insert(raw_name.clone())
  {
    let fresh = ctx.fresh_tmp(&raw_name);
    ctx.local_renames.insert((param.sym.clone(), param.idx), fresh.clone());
    fresh
  } else {
    ctx.local_renames.remove(&(param.sym.clone(), param.idx));
    raw_name
  };
  let decl_kw = if exprs_mutate_local(body, param) { "let" } else { "const" };
  let _ = writeln!(out, "{pad}{decl_kw} {bind_name} = {rhs_js};");
  inner_bound.insert(bind_name.clone());
  ctx.in_scope.insert(bind_name);
}

fn emit_inline_hof_operand(
  operand: &TypedExpr,
  prefix: &str,
  indent: usize,
  bound: &HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) -> String {
  let pad = " ".repeat(indent);
  let tmp = ctx.fresh_tmp(prefix);
  if should_emit_init_as_stmt(operand, ctx) {
    let _ = writeln!(out, "{pad}let {tmp};");
    let prev_recur = ctx.recur_params.take();
    let prev_scope = ctx.in_scope.clone();
    let prev_renames = ctx.local_renames.clone();
    let mut op_bound = bound.clone();
    let needs_block = matches!(operand.kind, TypedExprKind::Let { .. } | TypedExprKind::Do(_));
    let inner_indent = if needs_block {
      let _ = writeln!(out, "{pad}{{");
      indent + 2
    } else {
      indent
    };
    emit_stmt_to_target(
      operand,
      StmtTarget::Assign {
        lhs: &tmp,
        break_label: None,
      },
      inner_indent,
      &mut op_bound,
      ctx,
      out,
    );
    if needs_block {
      let _ = writeln!(out, "{pad}}}");
    }
    ctx.in_scope = prev_scope;
    ctx.local_renames = prev_renames;
    ctx.recur_params = prev_recur;
  } else {
    let op_js = emit_expr(operand, ctx);
    let _ = writeln!(out, "{pad}const {tmp} = {op_js};");
  }
  tmp
}

/// Inline statement-position `List<T>` `.filter`, `.map`, and `.fold`/`.foldl` with an inline lambda
/// directly into hygienic JS `for` loops without closure allocation or generic runtime helper dispatch.
pub(super) fn try_emit_inline_list_hof_stmt_to_target(
  expr: &TypedExpr,
  target: StmtTarget<'_>,
  indent: usize,
  bound: &HashSet<String>,
  ctx: &mut EmitContext<'_>,
  out: &mut String,
) -> bool {
  let Some(hof) = extract_inline_list_hof(expr, ctx) else {
    return false;
  };
  let pad = " ".repeat(indent);

  match hof {
    InlineListHof::Filter { list, func } => {
      let xs_tmp = emit_inline_hof_operand(list, "xs", indent, bound, ctx, out);
      let len_tmp = ctx.fresh_tmp("len");
      let out_tmp = ctx.fresh_tmp("out");
      let i_tmp = ctx.fresh_tmp("i");
      let _ = writeln!(out, "{pad}const {len_tmp} = {xs_tmp}.length;");
      let _ = writeln!(out, "{pad}const {out_tmp} = [];");
      let _ = writeln!(out, "{pad}for (let {i_tmp} = 0; {i_tmp} < {len_tmp}; {i_tmp}++) {{");

      let prev_scope = ctx.in_scope.clone();
      let prev_renames = ctx.local_renames.clone();
      let prev_recur = ctx.recur_params.take();
      let mut iter_bound = bound.clone();
      let mut seen_params = HashSet::with_capacity(1);

      let direct_param_name = func.params.first().and_then(|param| {
        if param.sym.as_ref() == "_" || exprs_mutate_local(&func.body, param) {
          return None;
        }
        let raw_name = mangle_local(param);
        let top_level_collision = ctx
          .program
          .modules
          .get(&ctx.current_ns)
          .is_some_and(|m| m.defs.keys().any(|d| mangle_ident(d) == raw_name))
          || raw_name.contains("__");
        if iter_bound.contains(&raw_name)
          || ctx.in_scope.contains(&raw_name)
          || top_level_collision
          || raw_name == xs_tmp
          || raw_name == len_tmp
          || raw_name == out_tmp
          || raw_name == i_tmp
        {
          return None;
        }
        Some((param, raw_name))
      });

      let push_var = if let Some((param, raw_name)) = direct_param_name {
        let _ = writeln!(out, "{pad}  const {raw_name} = {xs_tmp}[{i_tmp}];");
        ctx.local_renames.remove(&(param.sym.clone(), param.idx));
        iter_bound.insert(raw_name.clone());
        ctx.in_scope.insert(raw_name.clone());
        raw_name
      } else {
        let el_tmp = ctx.fresh_tmp("el");
        let _ = writeln!(out, "{pad}  const {el_tmp} = {xs_tmp}[{i_tmp}];");
        if let Some(param) = func.params.first() {
          bind_inline_callback_param(param, &el_tmp, &func.body, indent + 2, &mut iter_bound, &mut seen_params, ctx, out);
        }
        el_tmp
      };

      if func.body.len() == 1 && is_simple_non_block_expr(&func.body[0]) && !should_emit_init_as_stmt(&func.body[0], ctx) {
        let cond_js = emit_expr(&func.body[0], ctx);
        let _ = writeln!(out, "{pad}  if ({cond_js}) {{");
        let _ = writeln!(out, "{pad}    {out_tmp}.push({push_var});");
        let _ = writeln!(out, "{pad}  }}");
      } else {
        let keep_tmp = ctx.fresh_tmp("keep");
        let _ = writeln!(out, "{pad}  let {keep_tmp};");
        emit_body_to_target(
          &func.body,
          StmtTarget::Assign {
            lhs: &keep_tmp,
            break_label: None,
          },
          indent + 2,
          &mut iter_bound,
          ctx,
          out,
        );
        let _ = writeln!(out, "{pad}  if ({keep_tmp}) {{");
        let _ = writeln!(out, "{pad}    {out_tmp}.push({push_var});");
        let _ = writeln!(out, "{pad}  }}");
      }

      ctx.in_scope = prev_scope;
      ctx.local_renames = prev_renames;
      ctx.recur_params = prev_recur;
      let _ = writeln!(out, "{pad}}}");
      emit_leaf_to_target(&out_tmp, target, indent, out);
      true
    }
    InlineListHof::Map { list, func } => {
      let xs_tmp = emit_inline_hof_operand(list, "xs", indent, bound, ctx, out);
      let len_tmp = ctx.fresh_tmp("len");
      let out_tmp = ctx.fresh_tmp("out");
      let i_tmp = ctx.fresh_tmp("i");
      let _ = writeln!(out, "{pad}const {len_tmp} = {xs_tmp}.length;");
      let _ = writeln!(out, "{pad}const {out_tmp} = new Array({len_tmp});");
      let _ = writeln!(out, "{pad}for (let {i_tmp} = 0; {i_tmp} < {len_tmp}; {i_tmp}++) {{");

      let prev_scope = ctx.in_scope.clone();
      let prev_renames = ctx.local_renames.clone();
      let prev_recur = ctx.recur_params.take();
      let mut iter_bound = bound.clone();
      let mut seen_params = HashSet::with_capacity(1);
      if let Some(param) = func.params.first() {
        let elem_rhs = format!("{xs_tmp}[{i_tmp}]");
        bind_inline_callback_param(
          param,
          &elem_rhs,
          &func.body,
          indent + 2,
          &mut iter_bound,
          &mut seen_params,
          ctx,
          out,
        );
      }

      let slot_lhs = format!("{out_tmp}[{i_tmp}]");
      emit_body_to_target(
        &func.body,
        StmtTarget::Assign {
          lhs: &slot_lhs,
          break_label: None,
        },
        indent + 2,
        &mut iter_bound,
        ctx,
        out,
      );

      ctx.in_scope = prev_scope;
      ctx.local_renames = prev_renames;
      ctx.recur_params = prev_recur;
      let _ = writeln!(out, "{pad}}}");
      emit_leaf_to_target(&out_tmp, target, indent, out);
      true
    }
    InlineListHof::Foldl { list, init, func } => {
      let xs_tmp = emit_inline_hof_operand(list, "xs", indent, bound, ctx, out);
      let acc_tmp = ctx.fresh_tmp("acc");
      if should_emit_init_as_stmt(init, ctx) {
        let _ = writeln!(out, "{pad}let {acc_tmp};");
        let prev_recur = ctx.recur_params.take();
        let prev_scope = ctx.in_scope.clone();
        let prev_renames = ctx.local_renames.clone();
        let mut init_bound = bound.clone();
        let needs_block = matches!(init.kind, TypedExprKind::Let { .. } | TypedExprKind::Do(_));
        let inner_indent = if needs_block {
          let _ = writeln!(out, "{pad}{{");
          indent + 2
        } else {
          indent
        };
        emit_stmt_to_target(
          init,
          StmtTarget::Assign {
            lhs: &acc_tmp,
            break_label: None,
          },
          inner_indent,
          &mut init_bound,
          ctx,
          out,
        );
        if needs_block {
          let _ = writeln!(out, "{pad}}}");
        }
        ctx.in_scope = prev_scope;
        ctx.local_renames = prev_renames;
        ctx.recur_params = prev_recur;
      } else {
        let init_js = emit_expr(init, ctx);
        let _ = writeln!(out, "{pad}let {acc_tmp} = {init_js};");
      }

      let len_tmp = ctx.fresh_tmp("len");
      let i_tmp = ctx.fresh_tmp("i");
      let _ = writeln!(out, "{pad}const {len_tmp} = {xs_tmp}.length;");
      let _ = writeln!(out, "{pad}for (let {i_tmp} = 0; {i_tmp} < {len_tmp}; {i_tmp}++) {{");

      let prev_scope = ctx.in_scope.clone();
      let prev_renames = ctx.local_renames.clone();
      let prev_recur = ctx.recur_params.take();
      let mut iter_bound = bound.clone();
      let mut seen_params = HashSet::with_capacity(2);
      if let Some(acc_param) = func.params.first() {
        bind_inline_callback_param(
          acc_param,
          &acc_tmp,
          &func.body,
          indent + 2,
          &mut iter_bound,
          &mut seen_params,
          ctx,
          out,
        );
      }
      if let Some(item_param) = func.params.get(1) {
        let elem_rhs = format!("{xs_tmp}[{i_tmp}]");
        bind_inline_callback_param(
          item_param,
          &elem_rhs,
          &func.body,
          indent + 2,
          &mut iter_bound,
          &mut seen_params,
          ctx,
          out,
        );
      }

      emit_body_to_target(
        &func.body,
        StmtTarget::Assign {
          lhs: &acc_tmp,
          break_label: None,
        },
        indent + 2,
        &mut iter_bound,
        ctx,
        out,
      );

      ctx.in_scope = prev_scope;
      ctx.local_renames = prev_renames;
      ctx.recur_params = prev_recur;
      let _ = writeln!(out, "{pad}}}");
      if let StmtTarget::Discard { break_label } = target {
        if let Some(lbl) = break_label {
          let _ = writeln!(out, "{pad}break {lbl};");
        }
      } else {
        emit_leaf_to_target(&acc_tmp, target, indent, out);
      }
      true
    }
    InlineListHof::Each { list, func } => {
      let xs_tmp = emit_inline_hof_operand(list, "xs", indent, bound, ctx, out);
      let len_tmp = ctx.fresh_tmp("len");
      let i_tmp = ctx.fresh_tmp("i");
      let _ = writeln!(out, "{pad}const {len_tmp} = {xs_tmp}.length;");
      let _ = writeln!(out, "{pad}for (let {i_tmp} = 0; {i_tmp} < {len_tmp}; {i_tmp}++) {{");

      let prev_scope = ctx.in_scope.clone();
      let prev_renames = ctx.local_renames.clone();
      let prev_recur = ctx.recur_params.take();
      let mut iter_bound = bound.clone();
      let mut seen_params = HashSet::with_capacity(1);
      if let Some(param) = func.params.first() {
        let elem_rhs = format!("{xs_tmp}[{i_tmp}]");
        bind_inline_callback_param(
          param,
          &elem_rhs,
          &func.body,
          indent + 2,
          &mut iter_bound,
          &mut seen_params,
          ctx,
          out,
        );
      }

      emit_body_to_target(
        &func.body,
        StmtTarget::Discard { break_label: None },
        indent + 2,
        &mut iter_bound,
        ctx,
        out,
      );

      ctx.in_scope = prev_scope;
      ctx.local_renames = prev_renames;
      ctx.recur_params = prev_recur;
      let _ = writeln!(out, "{pad}}}");
      emit_leaf_to_target("undefined", target, indent, out);
      true
    }
  }
}

/// Devirtualize built-in dot-methods on statically typed primitive and collection values
/// (`List`, `Map`, `Set`, `String`, `Number`, `Bool`, `Buffer`), avoiding `$callMethod`.
pub(super) fn try_emit_builtin_primitive_method_fast_path(
  receiver: &TypedExpr,
  method: &str,
  args: &[TypedExpr],
  ctx: &mut EmitContext<'_>,
) -> Option<String> {
  use CalcitTypeAnnotation as T;
  let expanded = T::expand_schema_alias(&receiver.ty);
  match expanded.as_ref() {
    T::List(el_ty) => {
      if method == "get-or"
        && let [i, d] = args
      {
        return Some(emit_list_get_or(receiver, i, d, ctx));
      }
      let r = emit_expr(receiver, ctx);
      match (method, args) {
        ("len" | "count", []) => Some(format!("({r}).length")),
        ("empty?", []) => Some(format!("(({r}).length === 0)")),
        ("empty", []) => Some(format!("(({r}), [])")),
        ("first", []) => Some(format!("$listFirst({r})")),
        ("last", []) => Some(format!("$listLast({r})")),
        ("rest", []) => Some(format!("({r}).slice(1)")),
        ("butlast", []) => Some(format!("({r}).slice(0, -1)")),
        ("reverse", []) => Some(format!("$listReverse({r})")),
        ("to-list", []) => Some(format!("({r})")),
        ("to-set", []) => Some(format!("$listToSet({r})")),
        ("distinct", []) => Some(format!("$listDistinct({r})")),
        ("max", []) => Some(format!("$collMax({r})")),
        ("min", []) => Some(format!("$collMin({r})")),
        ("append", [a]) => Some(format!("[...({r}), {}]", emit_expr(a, ctx))),
        ("prepend", [a]) => Some(format!("[{}, ...({r})]", emit_expr(a, ctx))),
        ("nth" | "get", [i]) => Some(format!("$nth({r}, {})", emit_expr(i, ctx))),
        ("contains?" | "contains-index?", [i]) => Some(format!("$listContains({r}, {})", emit_expr(i, ctx))),
        ("includes?", [item]) => {
          let item_js = emit_expr(item, ctx);
          if is_primitive_js_key_type(&item.ty) || is_primitive_js_key_type(el_ty) {
            Some(format!("(({r}).includes({item_js}))"))
          } else {
            Some(format!("$listIncludes({r}, {item_js})"))
          }
        }
        ("take", [n]) => Some(format!("$listTake({r}, {})", emit_expr(n, ctx))),
        ("take-last", [n]) => Some(format!("$listTakeLast({r}, {})", emit_expr(n, ctx))),
        ("drop", [n]) => Some(format!("$listDrop({r}, {})", emit_expr(n, ctx))),
        ("map", [f]) => Some(format!("$listMap({r}, {})", emit_expr(f, ctx))),
        ("map-indexed", [f]) => Some(format!("$listMapIndexed({r}, {})", emit_expr(f, ctx))),
        ("filter", [f]) => Some(format!("$listFilter({r}, {})", emit_expr(f, ctx))),
        ("filter-not", [f]) => Some(format!("$filterNot({r}, {})", emit_expr(f, ctx))),
        ("filter-map", [f]) => Some(format!("$filterMap({r}, {})", emit_expr(f, ctx))),
        ("flat-map" | "mapcat", [f]) => Some(format!("$flatMap({r}, {})", emit_expr(f, ctx))),
        ("fold" | "foldl" | "reduce", [init, f]) => Some(format!("$listFoldl({r}, {}, {})", emit_expr(init, ctx), emit_expr(f, ctx))),
        ("each", [f]) => Some(format!("$each({r}, {})", emit_expr(f, ctx))),
        ("find", [f]) => Some(format!("$listFind({r}, {})", emit_expr(f, ctx))),
        ("find-index", [f]) => Some(format!("$listFindIndex({r}, {})", emit_expr(f, ctx))),
        ("index-of", [x]) => Some(format!("$listIndexOf({r}, {})", emit_expr(x, ctx))),
        ("any?", [f]) => Some(format!("$any({r}, {})", emit_expr(f, ctx))),
        ("every?", [f]) => Some(format!("$every({r}, {})", emit_expr(f, ctx))),
        ("assoc", [i, v]) => Some(format!("$listAssoc({r}, {}, {})", emit_expr(i, ctx), emit_expr(v, ctx))),
        ("dissoc", [i]) => Some(format!("$listDissoc({r}, {})", emit_expr(i, ctx))),
        ("join-string" | "join-str", [sep]) => Some(format!("$joinString({r}, {})", emit_expr(sep, ctx))),
        ("eq?", [other]) => Some(format!("$eq({r}, {})", emit_expr(other, ctx))),
        _ => None,
      }
    }
    T::Map(_, _) => {
      let r = emit_expr(receiver, ctx);
      match (method, args) {
        ("len" | "count", []) => Some(format!("({r}).size")),
        ("empty?", []) => Some(format!("(({r}).size === 0)")),
        ("empty", []) => Some(format!("(({r}), new Map())")),
        ("keys", []) => Some(format!("new Set(({r}).keys())")),
        ("vals" | "values", []) => Some(format!("Array.from(({r}).values())")),
        ("to-list", []) => Some(format!("Array.from(({r}).entries())")),
        ("to-pairs", []) => Some(format!("$toPairs({r})")),
        ("to-map", []) => Some(format!("({r})")),
        ("get", [k]) => {
          let k_js = emit_expr(k, ctx);
          if is_primitive_map_key(receiver, k) {
            Some(format!("$mapGetPrim({r}, {k_js})"))
          } else {
            Some(format!("$mapGet({r}, {k_js})"))
          }
        }
        ("get-or", [k, d]) => {
          let k_js = emit_expr(k, ctx);
          let d_js = emit_expr(d, ctx);
          if is_primitive_map_key(receiver, k) {
            Some(format!("$mapGetPrimOr({r}, {k_js}, {d_js})"))
          } else {
            Some(format!("$mapGetOr({r}, {k_js}, {d_js})"))
          }
        }
        ("contains?" | "contains-key?", [k]) => {
          let k_js = emit_expr(k, ctx);
          if is_primitive_map_key(receiver, k) {
            Some(format!("(({r}).has({k_js}))"))
          } else {
            Some(format!("$mapHas({r}, {k_js})"))
          }
        }
        ("includes?" | "contains-value?", [v]) => Some(format!("$mapIncludes({r}, {})", emit_expr(v, ctx))),
        ("assoc", kvs) if kvs.len() >= 2 && kvs.len().is_multiple_of(2) => {
          let kvs_js: Vec<String> = kvs.iter().map(|a| emit_expr(a, ctx)).collect();
          if kvs.as_chunks::<2>().0.iter().all(|kv| is_primitive_map_key(receiver, &kv[0])) {
            Some(format!("$mapAssocPrim({r}, {})", kvs_js.join(", ")))
          } else {
            Some(format!("$mapAssoc({r}, {})", kvs_js.join(", ")))
          }
        }
        ("dissoc", ks) if !ks.is_empty() => {
          let ks_js: Vec<String> = ks.iter().map(|a| emit_expr(a, ctx)).collect();
          if ks.iter().all(|k| is_primitive_map_key(receiver, k)) {
            Some(format!("$mapDissocPrim({r}, {})", ks_js.join(", ")))
          } else {
            Some(format!("$mapDissoc({r}, {})", ks_js.join(", ")))
          }
        }
        ("merge", others) if !others.is_empty() => {
          let others_js: Vec<String> = others.iter().map(|a| emit_expr(a, ctx)).collect();
          Some(format!("$mapMerge({r}, {})", others_js.join(", ")))
        }
        ("map", [f]) => Some(format!("$mapMap({r}, {})", emit_expr(f, ctx))),
        ("filter", [f]) => Some(format!("$mapFilter({r}, {})", emit_expr(f, ctx))),
        ("foldl", [init, f]) => Some(format!("$listFoldl({r}, {}, {})", emit_expr(init, ctx), emit_expr(f, ctx))),
        ("foldl-kv", [init, f]) => Some(format!("$mapFoldKv({r}, {}, {})", emit_expr(init, ctx), emit_expr(f, ctx))),
        ("upsert", [k, d, f]) => Some(format!(
          "$mapUpsert({r}, {}, {}, {})",
          emit_expr(k, ctx),
          emit_expr(d, ctx),
          emit_expr(f, ctx)
        )),
        ("eq?", [other]) => Some(format!("$eq({r}, {})", emit_expr(other, ctx))),
        _ => None,
      }
    }
    T::Set(el_ty) => {
      let r = emit_expr(receiver, ctx);
      match (method, args) {
        ("len" | "count", []) => Some(format!("({r}).size")),
        ("empty?", []) => Some(format!("(({r}).size === 0)")),
        ("empty", []) => Some(format!("(({r}), new Set())")),
        ("to-list", []) => Some(format!("Array.from({r})")),
        ("to-set", []) => Some(format!("({r})")),
        ("contains?" | "includes?", [x]) => {
          let x_js = emit_expr(x, ctx);
          if is_primitive_js_key_type(&x.ty) || is_primitive_js_key_type(el_ty) {
            Some(format!("(({r}).has({x_js}))"))
          } else {
            Some(format!("$setHas({r}, {x_js})"))
          }
        }
        ("include", xs) if !xs.is_empty() => {
          let xs_js: Vec<String> = xs.iter().map(|a| emit_expr(a, ctx)).collect();
          Some(format!("$setInclude({r}, {})", xs_js.join(", ")))
        }
        ("exclude", xs) if !xs.is_empty() => {
          let xs_js: Vec<String> = xs.iter().map(|a| emit_expr(a, ctx)).collect();
          Some(format!("$setExclude({r}, {})", xs_js.join(", ")))
        }
        ("union", [other]) => Some(format!("$setUnion({r}, {})", emit_expr(other, ctx))),
        ("difference", [other]) => Some(format!("$setDiff({r}, {})", emit_expr(other, ctx))),
        ("intersection", [other]) => Some(format!("$setInter({r}, {})", emit_expr(other, ctx))),
        ("map", [f]) => Some(format!("$setMap({r}, {})", emit_expr(f, ctx))),
        ("filter", [f]) => Some(format!("$setFilter({r}, {})", emit_expr(f, ctx))),
        ("foldl", [init, f]) => Some(format!("$listFoldl({r}, {}, {})", emit_expr(init, ctx), emit_expr(f, ctx))),
        ("eq?", [other]) => Some(format!("$eq({r}, {})", emit_expr(other, ctx))),
        _ => None,
      }
    }
    T::String => {
      let r = emit_expr(receiver, ctx);
      match (method, args) {
        ("len" | "count", []) => Some(format!("Array.from({r}).length")),
        ("utf8-byte-count", []) => Some(format!("$utf8ByteCount({r})")),
        ("empty?", []) => Some(format!("(({r}).length === 0)")),
        ("blank?", []) => Some(format!("(({r}).trim().length === 0)")),
        ("trim", []) => Some(format!("({r}).trim()")),
        ("trim", [ch]) => Some(format!("$strTrim({r}, {})", emit_expr(ch, ctx))),
        ("split", [sep]) => Some(format!("$strSplit({r}, {})", emit_expr(sep, ctx))),
        ("split-lines", []) => Some(format!("$splitLines({r})")),
        ("starts-with?", [p]) => Some(format!("$startsWith({r}, {})", emit_expr(p, ctx))),
        ("ends-with?", [p]) => Some(format!("$endsWith({r}, {})", emit_expr(p, ctx))),
        ("strip-prefix", [p]) => Some(format!("$stripPrefix({r}, {})", emit_expr(p, ctx))),
        ("strip-suffix", [p]) => Some(format!("$stripSuffix({r}, {})", emit_expr(p, ctx))),
        ("includes?", [sub]) => Some(format!("(({r}).includes({}))", emit_expr(sub, ctx))),
        ("contains?" | "contains-index?", [idx]) => Some(format!("$strContains({r}, {})", emit_expr(idx, ctx))),
        ("replace", [from, to]) => Some(format!("$strReplace({r}, {}, {})", emit_expr(from, ctx), emit_expr(to, ctx))),
        ("first", []) => Some(format!("$strFirst({r})")),
        ("last", []) => Some(format!("$strLast({r})")),
        ("rest", []) => Some(format!("Array.from({r}).slice(1).join(\"\")")),
        ("nth", [idx]) => Some(format!("$strNthStrict({r}, {})", emit_expr(idx, ctx))),
        ("get", [idx]) => Some(format!("$strNth({r}, {})", emit_expr(idx, ctx))),
        ("escape", []) => Some(format!("JSON.stringify({r})")),
        ("parse-int", []) => Some(format!("$parseInt({r})")),
        ("to-string", []) => Some(format!("({r})")),
        ("add" | "mappend", [other]) => {
          let other_js = emit_expr(other, ctx);
          if is_string_type(&other.ty) {
            Some(format!("(({r}) + ({other_js}))"))
          } else {
            Some(format!("$strConcat2({r}, {other_js})"))
          }
        }
        ("eq?", [other]) => Some(format!("(({r}) === ({}))", emit_expr(other, ctx))),
        _ => None,
      }
    }
    T::Number | T::Numeric(_) => {
      let r = emit_expr(receiver, ctx);
      match (method, args) {
        ("add" | "mappend", [other]) => Some(format!("(({r}) + ({}))", emit_expr(other, ctx))),
        ("rem", [other]) => Some(emit_number_rem_expr(receiver, other, &r, &emit_expr(other, ctx), ctx)),
        ("fract", []) => Some(format!("$fract({r})")),
        ("round", []) => Some(format!("$round({r})")),
        ("floor", []) => Some(format!("Math.floor({r})")),
        ("ceil", []) => Some(format!("Math.ceil({r})")),
        ("sqrt", []) => Some(format!("Math.sqrt({r})")),
        ("sin", []) => Some(format!("Math.sin({r})")),
        ("cos", []) => Some(format!("Math.cos({r})")),
        ("pow", [other]) => Some(format!("$pow({r}, {})", emit_expr(other, ctx))),
        ("integer?", []) => Some(format!("Number.isInteger({r})")),
        ("to-radix", [radix]) => Some(format!("$formatRadix({r}, {})", emit_expr(radix, ctx))),
        ("empty", []) => Some(format!("(({r}), 0)")),
        ("to-string", []) => Some(format!("$formatNumber({r})")),
        ("eq?", [other]) => {
          let other_js = emit_expr(other, ctx);
          if can_use_strict_js_eq(receiver, other)
            || (matches!(T::expand_schema_alias(&other.ty).as_ref(), T::Number | T::Numeric(_))
              && (expr_int_abs_bound(receiver, ctx).is_some() || expr_int_abs_bound(other, ctx).is_some()))
          {
            Some(format!("(({r}) === ({other_js}))"))
          } else {
            Some(format!("$eq({r}, {other_js})"))
          }
        }
        _ => None,
      }
    }
    T::Bool | T::Tag => {
      let r = emit_expr(receiver, ctx);
      match (method, args) {
        ("to-string", []) => Some(format!("$turnStr({r})")),
        ("eq?", [other]) => Some(format!("(({r}) === ({}))", emit_expr(other, ctx))),
        _ => None,
      }
    }
    T::Buffer => {
      let r = emit_expr(receiver, ctx);
      match (method, args) {
        ("len" | "count", []) => Some(format!("({r}).length")),
        ("empty?", []) => Some(format!("(({r}).length === 0)")),
        ("empty", []) => Some(format!("(({r}), new Uint8Array(0))")),
        ("to-utf8", []) => Some(format!("$bufferToUtf8({r})")),
        ("to-bytes", []) => Some(format!("$bufferToBytes({r})")),
        ("get", [idx]) => Some(format!("$bufferGet({r}, {})", emit_expr(idx, ctx))),
        ("get-or", [idx, d]) => {
          let i_js = emit_expr(idx, ctx);
          let d_js = emit_expr(d, ctx);
          if is_simple_pure_expr(receiver) && is_simple_pure_expr(idx) && is_simple_pure_expr(d) {
            if expr_int_abs_bound(idx, ctx).is_some() {
              Some(format!("((({i_js}) >= 0 && ({i_js}) < ({r}).length) ? ({r})[{i_js}] : ({d_js}))"))
            } else {
              Some(format!(
                "((Number.isInteger({i_js}) && ({i_js}) >= 0 && ({i_js}) < ({r}).length) ? ({r})[{i_js}] : ({d_js}))"
              ))
            }
          } else {
            Some(format!("$bufferGetOr({r}, {i_js}, {d_js})"))
          }
        }
        ("slice", [start]) => Some(format!("$bufferSlice({r}, {})", emit_expr(start, ctx))),
        ("slice", [start, end]) => Some(format!("$slice({r}, {}, {})", emit_expr(start, ctx), emit_expr(end, ctx))),
        ("concat", [other]) => Some(format!("$bufferConcat({r}, {})", emit_expr(other, ctx))),
        ("eq?", [other]) => Some(format!("$eq({r}, {})", emit_expr(other, ctx))),
        _ => None,
      }
    }
    T::Tuple(_) => {
      let r = emit_expr(receiver, ctx);
      match (method, args) {
        ("fold" | "foldl" | "reduce", [init, f]) => Some(format!("$listFoldl({r}, {}, {})", emit_expr(init, ctx), emit_expr(f, ctx))),
        _ => None,
      }
    }
    _ if method == "foldl" && args.len() == 2 => {
      let r = emit_expr(receiver, ctx);
      let init = emit_expr(&args[0], ctx);
      let f = emit_expr(&args[1], ctx);
      Some(format!("$foldableFoldl({r}, {init}, {f})"))
    }
    _ => None,
  }
}

pub(super) fn emit_number_rem_expr(lhs: &TypedExpr, rhs: &TypedExpr, lhs_js: &str, rhs_js: &str, ctx: &EmitContext<'_>) -> String {
  let const_safe_rhs = matches!(
    &rhs.kind,
    TypedExprKind::Literal(calcit_core::typed_ir::TypedLiteral::Number(n))
      if n.is_finite() && n.fract() == 0.0 && *n != 0.0 && n.abs() <= 9_007_199_254_740_991.0
  );
  if const_safe_rhs {
    let lhs_proven_safe_int = expr_int_abs_bound(lhs, ctx).is_some()
      || matches!(
        CalcitTypeAnnotation::expand_schema_alias(&lhs.ty).as_ref(),
        CalcitTypeAnnotation::Numeric(
          calcit_core::calcit::CalcitNumericRefinement::Int8
            | calcit_core::calcit::CalcitNumericRefinement::Int16
            | calcit_core::calcit::CalcitNumericRefinement::Int32
            | calcit_core::calcit::CalcitNumericRefinement::Int64
            | calcit_core::calcit::CalcitNumericRefinement::UInt8
            | calcit_core::calcit::CalcitNumericRefinement::UInt16
            | calcit_core::calcit::CalcitNumericRefinement::UInt32
            | calcit_core::calcit::CalcitNumericRefinement::UInt64
            | calcit_core::calcit::CalcitNumericRefinement::Char
        )
      );
    if lhs_proven_safe_int {
      format!("((({lhs_js}) % ({rhs_js})) + 0)")
    } else {
      format!("$numberRemConst({lhs_js}, {rhs_js})")
    }
  } else {
    format!("$numberRem({lhs_js}, {rhs_js})")
  }
}
