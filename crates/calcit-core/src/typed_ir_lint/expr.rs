//! Bottom-up expression synthesis, type preservation, annotation checking,
//! and tail-recursion (`recur`) verification.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CORE_NS, Calcit, CalcitProc, CalcitTypeAnnotation, canonical_type_hash};
use crate::typed_ir::{TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedTypeValue};

use super::calls::{CallLintArgs, lookup_global_value_type, proc_forwarder_arity, verify_direct_call};
use super::defs::{FnVerifyCtx, LocalScope, push_err, verify_typed_fn};
use super::env::CoreLintEnv;
use super::generics::{bind_generic_vars, check_where_bounds, infer_buflist_elem_ty_for_lint};
use super::match_check::verify_match_expr;
use super::methods::{check_fn_signature_call, lookup_trait_method_type, verify_method_call};
use super::narrowing::{join_branches_with_decode_fallback, narrow_scopes_for_if};
use super::procs::verify_proc_call;
use super::subtype::{
  canonical_type_var_name, contains_dynamic_type, core_option_type, extract_core_option_payload, fn_has_static_decode_boundary,
  fn_type_from_typed_fn, has_never_type_arg, is_anonymous_enum_def, is_any_struct_type, is_trait_object_safe, same_struct_identity,
  specialize_trait_method_sig,
};
use super::{CoreLintError, CoreLintErrorKind, CoreLintReport};

/// Evaluates a runtime type predicate on a statically typed local when checking a single `:cases`
/// specialization, pruning branches that are statically dead for that case's argument types.
pub(super) fn eval_static_type_predicate(ctx: &FnVerifyCtx<'_, '_>, cond: &TypedExpr, scope: &LocalScope) -> Option<bool> {
  match &cond.kind {
    TypedExprKind::Literal(TypedLiteral::Bool(b)) => Some(*b),
    TypedExprKind::CallProc {
      proc: CalcitProc::Not,
      args,
    } if args.len() == 1 => eval_static_type_predicate(ctx, &args[0], scope).map(|b| !b),
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "not" && args.len() == 1 => {
      eval_static_type_predicate(ctx, &args[0], scope).map(|b| !b)
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeEquals,
      args,
    } if args.len() == 2 => {
      if let TypedExprKind::CallProc {
        proc: CalcitProc::TypeOf,
        args: typeof_args,
      } = &args[0].kind
        && let Some(TypedExprKind::Local { sym, idx }) = typeof_args.first().map(|e| &e.kind)
        && let TypedExprKind::Literal(TypedLiteral::Tag(t)) = &args[1].kind
        && let Some(bound_ty) = scope.get(&(sym.clone(), *idx))
      {
        return static_type_matches_tag(ctx.env, bound_ty, ctx.ns, t.ref_str());
      }
      None
    }
    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } if callee_ns.as_ref() == CORE_NS && args.len() == 1 => {
      let TypedExprKind::Local { sym, idx } = &args[0].kind else {
        return None;
      };
      let bound_ty = scope.get(&(sym.clone(), *idx))?;
      let tag = match callee_def.as_ref() {
        "list?" => "list",
        "string?" => "string",
        "number?" => "number",
        "map?" => "map",
        "set?" => "set",
        "nil?" => "nil",
        "bool?" => "bool",
        "tag?" => "tag",
        "symbol?" => "symbol",
        "fn?" => "fn",
        _ => return None,
      };
      static_type_matches_tag(ctx.env, bound_ty, ctx.ns, tag)
    }
    TypedExprKind::CallProc { proc, args } if args.len() == 1 => {
      let TypedExprKind::Local { sym, idx } = &args[0].kind else {
        return None;
      };
      let bound_ty = scope.get(&(sym.clone(), *idx))?;
      let tag = match proc {
        CalcitProc::ListQuestion => "list",
        CalcitProc::StringQuestion => "string",
        CalcitProc::NumberQuestion => "number",
        CalcitProc::MapQuestion => "map",
        CalcitProc::SetQuestion => "set",
        CalcitProc::NilQuestion => "nil",
        CalcitProc::BoolQuestion => "bool",
        CalcitProc::TagQuestion => "tag",
        CalcitProc::SymbolQuestion => "symbol",
        CalcitProc::FnQuestion => "fn",
        _ => return None,
      };
      static_type_matches_tag(ctx.env, bound_ty, ctx.ns, tag)
    }
    _ => None,
  }
}

pub(super) fn static_type_matches_tag(
  env: &CoreLintEnv<'_>,
  ty: &Arc<CalcitTypeAnnotation>,
  ns: &str,
  expected_tag: &str,
) -> Option<bool> {
  let u = env.unfold_type_alias(ty, ns);
  let actual_tag = match u.as_ref() {
    CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) => "list",
    CalcitTypeAnnotation::String => "string",
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => "number",
    CalcitTypeAnnotation::Map(_, _) => "map",
    CalcitTypeAnnotation::Set(_) => "set",
    CalcitTypeAnnotation::Nil => "nil",
    CalcitTypeAnnotation::Bool => "bool",
    CalcitTypeAnnotation::Tag => "tag",
    CalcitTypeAnnotation::Symbol => "symbol",
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => "fn",
    CalcitTypeAnnotation::Struct(_, _) | CalcitTypeAnnotation::StructValue(_) => "struct",
    CalcitTypeAnnotation::Enum(_, _) | CalcitTypeAnnotation::EnumValue(_) => "enum",
    _ => return None,
  };
  Some(actual_tag == expected_tag)
}

pub(super) fn verify_expr_in_case(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if let TypedExprKind::If {
    cond,
    then_branch,
    else_branch,
  } = &expr.kind
    && let Some(decided) = eval_static_type_predicate(ctx, cond, scope)
  {
    let (then_scope, else_scope) = narrow_scopes_for_if(ctx, cond, scope);
    return if decided {
      verify_expr_in_case(ctx, then_branch, &then_scope, report, errors)
    } else {
      verify_expr_in_case(ctx, else_branch, &else_scope, report, errors)
    };
  }
  verify_expr(ctx, expr, scope, report, errors)
}

pub(super) fn verify_expr(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let err_start = errors.len();
  let result = verify_expr_inner(ctx, expr, scope, report, errors);
  let direct_loc = expr.location.as_deref().filter(|loc| !loc.coord.is_empty());
  if let Some(loc) = direct_loc {
    for err in &mut errors[err_start..] {
      if err.location.is_none() {
        err.location = Some(loc.clone());
      }
    }
  } else {
    for err in &mut errors[err_start..] {
      if err.location.is_none() {
        err.location_inherited = true;
      }
    }
  }
  result
}

pub(super) fn verify_expr_inner(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  report.expressions_checked += 1;
  let env = ctx.env;
  let ns = ctx.ns;
  let owner = ctx.owner;

  if !ctx.allow_decode_dyn && contains_dynamic_type(&expr.ty) {
    push_err(
      errors,
      owner,
      CoreLintErrorKind::DynamicLeakage,
      format!("expression carries unsealed dynamic type `{}`", expr.ty.to_brief_string()),
    );
  }

  match &expr.kind {
    TypedExprKind::Opaque(raw) => {
      push_err(
        errors,
        owner,
        CoreLintErrorKind::OpaqueNode,
        format!("unlowered `Opaque` form in Typed Core IR: {raw}"),
      );
      None
    }

    TypedExprKind::Literal(lit) => {
      let synth = match lit {
        TypedLiteral::Unit => Arc::new(CalcitTypeAnnotation::Unit),
        TypedLiteral::Nil => Arc::new(CalcitTypeAnnotation::Nil),
        TypedLiteral::Bool(_) => Arc::new(CalcitTypeAnnotation::Bool),
        TypedLiteral::Number(n) => {
          if let CalcitTypeAnnotation::Numeric(refinement) = expr.ty.as_ref()
            && refinement.accepts(*n)
          {
            expr.ty.clone()
          } else {
            Arc::new(CalcitTypeAnnotation::Number)
          }
        }
        TypedLiteral::Str(_) => Arc::new(CalcitTypeAnnotation::String),
        TypedLiteral::Tag(_) => Arc::new(CalcitTypeAnnotation::Tag),
        TypedLiteral::Buffer(_) => Arc::new(CalcitTypeAnnotation::Buffer),
      };
      check_node_annotation(ctx, "literal", &expr.ty, &synth, false, errors);
      Some(synth)
    }

    TypedExprKind::Local { sym, idx } => {
      let Some(bound_ty) = scope.get(&(sym.clone(), *idx)) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::UnboundLocal,
          format!("unbound local variable `{sym}` (idx {idx})"),
        );
        return None;
      };
      if !scope.contains_key(&(Arc::from(format!("#narrowed:{sym}")), *idx)) {
        check_node_annotation(ctx, &format!("local `{sym}`"), &expr.ty, bound_ty, false, errors);
      }
      Some(bound_ty.clone())
    }

    TypedExprKind::GlobalRef {
      ns: ref_ns, def: ref_def, ..
    } => {
      let Some(global_ty) = lookup_global_value_type(env, ref_ns, ref_def) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::UnresolvedGlobal,
          format!("unresolved global reference `{ref_ns}/{ref_def}`"),
        );
        return None;
      };
      check_node_annotation(ctx, &format!("global `{ref_ns}/{ref_def}`"), &expr.ty, &global_ty, false, errors);
      Some(global_ty)
    }

    TypedExprKind::TypeValue(tv) => {
      let synth = match tv {
        TypedTypeValue::StructDef(s) => Arc::new(CalcitTypeAnnotation::StructDef(s.clone())),
        TypedTypeValue::EnumDef(e) => Arc::new(CalcitTypeAnnotation::EnumDef(e.clone())),
        TypedTypeValue::Trait(t) => Arc::new(CalcitTypeAnnotation::Trait(t.clone())),
        TypedTypeValue::Impl(i) => Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Impl(i.clone())))),
      };
      check_node_annotation(ctx, "type value", &expr.ty, &synth, false, errors);
      Some(synth)
    }

    TypedExprKind::Let { binding, init, body } => {
      if !ctx.allow_decode_dyn && contains_dynamic_type(&binding.ty) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!(
            "`let` binding `{}` has unsealed dynamic type `{}`",
            binding.sym,
            binding.ty.to_brief_string()
          ),
        );
      }
      let init_ty = verify_expr(ctx, init, scope, report, errors);
      let unannotated_decode_let = ctx.allow_decode_dyn && matches!(binding.ty.as_ref(), CalcitTypeAnnotation::Never);
      if let Some(actual_init) = &init_ty
        && !contains_dynamic_type(&binding.ty)
        && !unannotated_decode_let
        && !env.is_subtype(actual_init, &binding.ty, ns)
      {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "`let` binding `{}` initializer synthesizes `{}`, expected `{}`",
            binding.sym,
            actual_init.to_brief_string(),
            binding.ty.to_brief_string()
          ),
        );
      }

      let mut inner_scope = scope.clone();
      inner_scope.remove(&(Arc::from(format!("#narrowed:{}", binding.sym)), binding.idx));
      inner_scope.remove(&(Arc::from(format!("#narrowed_open_fn:{}", binding.sym)), binding.idx));
      let excl_prefix = format!("#union_excluded:{}:", binding.sym);
      inner_scope.retain(|(k, i), _| !(*i == binding.idx && k.starts_with(&excl_prefix)));
      let proven_diverging_fn = init_ty
        .as_ref()
        .and_then(|ty| env.resolve_to_fn(ty, ns))
        .is_some_and(|sig| matches!(sig.return_type.as_ref(), CalcitTypeAnnotation::Never));
      let scope_binding_ty = if unannotated_decode_let && let Some(actual_init) = &init_ty {
        actual_init.clone()
      } else if (proven_diverging_fn
        || matches!(
          binding.ty.as_ref(),
          CalcitTypeAnnotation::Custom(c)
            if matches!(c.as_ref(), Calcit::Tag(t) if matches!(t.ref_str(), "trait" | "struct-def" | "enum-def" | "impl"))
        ))
        && let Some(actual_init) = &init_ty
        && !contains_dynamic_type(actual_init)
        && env.is_subtype(actual_init, &binding.ty, ns)
      {
        actual_init.clone()
      } else {
        binding.ty.clone()
      };
      inner_scope.insert((binding.sym.clone(), binding.idx), scope_binding_ty);
      if let TypedExprKind::CallProc {
        proc: CalcitProc::NativeBufListNew,
        args: init_args,
      } = &init.kind
      {
        let elem_ty = infer_buflist_elem_ty_for_lint(ctx, binding.sym.as_ref(), binding.idx, init_args, body, &inner_scope);
        inner_scope.insert((Arc::from(format!("#buflist:{}", binding.sym)), binding.idx), elem_ty);
      }

      let body_ty = if body.is_empty() {
        Some(Arc::new(CalcitTypeAnnotation::Unit))
      } else {
        let mut last = None;
        for item in body {
          last = verify_expr(ctx, item, &inner_scope, report, errors);
        }
        last
      }?;
      check_node_annotation(ctx, "`let` expression", &expr.ty, &body_ty, true, errors);
      Some(body_ty)
    }

    TypedExprKind::Do(items) => {
      if items.is_empty() {
        let unit = Arc::new(CalcitTypeAnnotation::Unit);
        check_node_annotation(ctx, "empty `do`", &expr.ty, &unit, false, errors);
        return Some(unit);
      }
      let mut last = None;
      for item in items {
        last = verify_expr(ctx, item, scope, report, errors);
      }
      let synth = last?;
      check_node_annotation(ctx, "`do` block", &expr.ty, &synth, true, errors);
      Some(synth)
    }

    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      if let Some(cond_ty) = verify_expr(ctx, cond, scope, report, errors)
        && !env.is_subtype(&cond_ty, &CalcitTypeAnnotation::Bool, ns)
      {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::TypeMismatch,
          format!("`if` condition must synthesize `Bool`, got `{}`", cond_ty.to_brief_string()),
        );
      }
      let (then_scope, else_scope) = narrow_scopes_for_if(ctx, cond, scope);
      let then_ty = verify_expr(ctx, then_branch, &then_scope, report, errors);
      let else_ty = verify_expr(ctx, else_branch, &else_scope, report, errors);
      let (Some(t1), Some(t2)) = (then_ty, else_ty) else {
        return None;
      };
      let Some(joined) = join_branches_with_decode_fallback(ctx, &expr.ty, &t1, &t2) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "incompatible `if` branch types: then synthesizes `{}`, else synthesizes `{}`",
            t1.to_brief_string(),
            t2.to_brief_string()
          ),
        );
        return None;
      };
      check_node_annotation(ctx, "`if` expression", &expr.ty, &joined, true, errors);
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&joined, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(joined)
      }
    }

    TypedExprKind::Recur(args) => {
      let arg_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> = args.iter().map(|a| verify_expr(ctx, a, scope, report, errors)).collect();
      let Some(target_fn) = ctx.recur_target else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidRecur,
          "`recur` used outside of a function or lambda body",
        );
        return None;
      };

      check_recur_args(ctx, target_fn, &arg_tys, errors);
      let never_ty = Arc::new(CalcitTypeAnnotation::Never);
      if !matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Never) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidRecur,
          format!("`recur` node must have type `Never`, got `{}`", expr.ty.to_brief_string()),
        );
      }
      Some(never_ty)
    }

    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      let inline_try_body = callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&try-catch";
      let checked_js_conversion = ctx.js_target_mode
        && callee_ns.as_ref() == CORE_NS
        && matches!(callee_def.as_ref(), "decode-map-as" | "try-decode-map-as")
        && !contains_dynamic_type(&expr.ty);
      let arg_tys = args
        .iter()
        .enumerate()
        .map(|(idx, arg)| {
          // JS emits this synthetic thunk in the enclosing function's control-flow scope.
          if inline_try_body
            && idx == 0
            && let TypedExprKind::Lambda(body) = &arg.kind
            && body.params.is_empty()
            && body.rest_param.is_none()
            && let [expression] = body.body.as_slice()
          {
            report.expressions_checked += 1;
            let actual = verify_expr(ctx, expression, scope, report, errors)?;
            check_node_annotation(ctx, "inlined try body", &body.return_ty, &actual, true, errors);
            let thunk = fn_type_from_typed_fn(body);
            check_node_annotation(ctx, "inlined try thunk", &arg.ty, &thunk, false, errors);
            return Some(thunk);
          }
          if checked_js_conversion
            && idx == 0
            && let TypedExprKind::JsHostBoundary(
              op @ (crate::typed_ir::TypedJsHostOp::ToCalcitData { .. } | crate::typed_ir::TypedJsHostOp::ExtractCirruEdn { .. }),
            ) = &arg.kind
          {
            report.expressions_checked += 1;
            let mut valid = true;
            op.for_each_child(|child| {
              valid &= verify_expr(ctx, child, scope, report, errors).is_some();
            });
            return valid.then(|| Arc::new(CalcitTypeAnnotation::Dynamic));
          }
          verify_expr(ctx, arg, scope, report, errors)
        })
        .collect::<Option<Vec<_>>>()?;
      let label = format!("direct call `{callee_ns}/{callee_def}`");
      let ret_ty = verify_direct_call(
        ctx,
        callee_ns,
        callee_def,
        CallLintArgs {
          raw_args: Some(args),
          arg_tys: &arg_tys,
          scope,
        },
        &expr.ty,
        &label,
        errors,
      )?;
      check_node_annotation(ctx, &label, &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::CallProc { proc, args } => {
      let arg_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> = args.iter().map(|a| verify_expr(ctx, a, scope, report, errors)).collect();
      let resolved_args: Vec<Arc<CalcitTypeAnnotation>> = arg_tys.into_iter().collect::<Option<Vec<_>>>()?;

      let label = format!("proc call `{}`", proc.as_ref());
      let ret_ty = verify_proc_call(
        ctx,
        *proc,
        CallLintArgs {
          raw_args: Some(args),
          arg_tys: &resolved_args,
          scope,
        },
        &expr.ty,
        &label,
        errors,
      )?;
      let ret_ty = if resolved_args.iter().any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Never)) {
        Arc::new(CalcitTypeAnnotation::Never)
      } else {
        ret_ty
      };
      check_node_annotation(ctx, &label, &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::CallDynamic { callee, args } => {
      let callee_ty = verify_expr(ctx, callee, scope, report, errors)?;
      let arg_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> = args.iter().map(|a| verify_expr(ctx, a, scope, report, errors)).collect();
      let resolved_args: Vec<Arc<CalcitTypeAnnotation>> = arg_tys.into_iter().collect::<Option<Vec<_>>>()?;

      let unfolded_callee = env.unfold_type_alias(&callee_ty, ns);
      let is_narrowed_open_fn_callee = matches!(unfolded_callee.as_ref(), CalcitTypeAnnotation::DynFn)
        && matches!(
          &callee.kind,
          TypedExprKind::Local { sym, idx }
            if scope.contains_key(&(Arc::from(format!("#narrowed_open_fn:{sym}")), *idx))
        );
      if ctx.allow_decode_dyn
        && (matches!(unfolded_callee.as_ref(), CalcitTypeAnnotation::Dynamic)
          || (ctx.js_target_mode && matches!(unfolded_callee.as_ref(), CalcitTypeAnnotation::JsObject))
          || is_narrowed_open_fn_callee)
      {
        if resolved_args.iter().any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Never)) {
          return Some(Arc::new(CalcitTypeAnnotation::Never));
        }
        // An open or host-module callee at an authorized decode boundary yields an open result.
        return Some(Arc::new(CalcitTypeAnnotation::Dynamic));
      }

      let Some(fn_sig) = env.resolve_to_fn(&callee_ty, ns) else {
        let is_js_host_callee = matches!(unfolded_callee.as_ref(), CalcitTypeAnnotation::JsObject)
          || env
            .resolve_struct(unfolded_callee.as_ref(), ns)
            .is_some_and(|(s, _)| s.definition_ref.as_deref() == Some("calcit.core/JsCallable"));
        let msg = if is_js_host_callee {
          format!(
            "dynamic call target must have a closed `Fn` type, got `{}` (narrow JS host functions with `js-cast` / `try-js-cast` to a closed `Fn` signature inside a `:features :js-ffi` adapter, or declare a `defexternal` host trait / `:ffi :js` binding)",
            callee_ty.to_brief_string()
          )
        } else {
          format!(
            "dynamic call target must have a closed `Fn` type, got `{}`",
            callee_ty.to_brief_string()
          )
        };
        push_err(errors, owner, CoreLintErrorKind::TypeMismatch, msg);
        return None;
      };

      let ret_ty = check_fn_signature_call(
        ctx,
        &fn_sig,
        None,
        false,
        &resolved_args,
        &expr.ty,
        "higher-order function call",
        errors,
      )?;
      let ret_ty = if resolved_args.iter().any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Never)) {
        Arc::new(CalcitTypeAnnotation::Never)
      } else {
        ret_ty
      };
      check_node_annotation(ctx, "higher-order function call", &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::CallMethod { receiver, method, args } => {
      let recv_ty = verify_expr(ctx, receiver, scope, report, errors)?;
      let arg_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> = args.iter().map(|a| verify_expr(ctx, a, scope, report, errors)).collect();
      let resolved_args: Vec<Arc<CalcitTypeAnnotation>> = arg_tys.into_iter().collect::<Option<Vec<_>>>()?;

      let ret_ty = verify_method_call(ctx, &recv_ty, method.as_ref(), &resolved_args, &expr.ty, errors)?;
      check_node_annotation(ctx, &format!("method call `.{method}`"), &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::TraitCall {
      trait_def,
      trait_ref,
      method,
      receiver,
      args,
    } => {
      let trait_ref_ty = verify_expr(ctx, trait_ref, scope, report, errors);
      let recv_ty = verify_expr(ctx, receiver, scope, report, errors)?;
      let arg_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> = args.iter().map(|a| verify_expr(ctx, a, scope, report, errors)).collect();
      let resolved_args: Vec<Arc<CalcitTypeAnnotation>> = arg_tys.into_iter().collect::<Option<Vec<_>>>()?;

      let resolved_trait = trait_def
        .clone()
        .or_else(|| trait_ref_ty.as_ref().and_then(|t| env.resolve_trait(t, ns)));
      let Some(target_trait) = resolved_trait else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!("`&trait-call` for `:{method}` could not resolve target trait definition"),
        );
        return None;
      };

      if !env.type_implements_trait(&recv_ty, &target_trait, ns, &ctx.type_var_bounds) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!(
            "receiver of type `{}` does not implement trait `{}` in `&trait-call :{method}`",
            recv_ty.to_brief_string(),
            target_trait.name
          ),
        );
      }

      let Some(method_ty) = lookup_trait_method_type(&target_trait, method.ref_str()) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!("method `:{method}` does not exist on trait `{}`", target_trait.name),
        );
        return None;
      };
      let Some(method_sig) = env.resolve_to_fn(&method_ty, ns) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!(
            "trait `{}` member `:{method}` does not have a callable `Fn` signature",
            target_trait.name
          ),
        );
        return None;
      };

      let mut full_args = Vec::with_capacity(1 + resolved_args.len());
      full_args.push(recv_ty.clone());
      full_args.extend(resolved_args);

      let mut specialized_sig = specialize_trait_method_sig(&method_sig, &recv_ty);
      if !specialized_sig.arg_types.is_empty() {
        specialized_sig.arg_types[0] = recv_ty;
      }

      let label = format!("trait call `{}/{}`", target_trait.name, method);
      let ret_ty = check_fn_signature_call(ctx, &specialized_sig, None, false, &full_args, &expr.ty, &label, errors)?;
      check_node_annotation(ctx, &label, &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::StructConstruct { struct_def, fields } => {
      let mut field_tys = Vec::with_capacity(fields.len());
      for (tag, val_expr) in fields {
        let val_ty = verify_expr(ctx, val_expr, scope, report, errors);
        field_tys.push((tag, val_ty));
      }

      let Some(def) = struct_def.as_ref() else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidStructOp,
          "anonymous struct construction without nominal `struct_def` is forbidden in Typed Core",
        );
        return None;
      };

      let struct_owner_ns = def
        .definition_ref
        .as_deref()
        .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
        .unwrap_or("");
      let mut seen_fields: HashSet<EdnTag> = HashSet::new();
      let mut generic_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();

      for (field_tag, maybe_val_ty) in &field_tys {
        if !seen_fields.insert((*field_tag).clone()) {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidStructOp,
            format!("duplicate field `{field_tag}` in `{}` struct construction", def.name),
          );
          continue;
        }
        let Some(field_idx) = def.index_of(field_tag.ref_str()) else {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidStructOp,
            format!("unknown field `{field_tag}` in struct `{}`", def.name),
          );
          continue;
        };
        if let (Some(expected_tmpl), Some(val_ty)) = (def.field_types.get(field_idx), maybe_val_ty) {
          let qual_tmpl = env.qualify_type_refs_in_ns(expected_tmpl, struct_owner_ns);
          bind_generic_vars(env, &qual_tmpl, val_ty, &def.generics, &mut generic_bindings, ns);
        }
      }

      for (idx, required_field) in def.fields.iter().enumerate() {
        if !seen_fields.contains(required_field) && def.field_default(idx).is_none() {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidStructOp,
            format!("missing required field `{required_field}` in struct `{}`", def.name),
          );
        }
      }

      // Allow `expr.ty` to supply uninferred generic args (e.g. an empty `List<Never>` field).
      if !def.generics.is_empty()
        && let Some((annot_s, annot_args)) = env.resolve_struct(&expr.ty, ns)
        && same_struct_identity(def, &annot_s)
        && annot_args.len() == def.generics.len()
      {
        for (g, a) in def.generics.iter().zip(annot_args.iter()) {
          generic_bindings.entry(g.clone()).or_insert_with(|| a.clone());
        }
      }

      for (field_tag, maybe_val_ty) in &field_tys {
        if let (Some(field_idx), Some(val_ty)) = (def.index_of(field_tag.ref_str()), maybe_val_ty)
          && let Some(expected_tmpl) = def.field_types.get(field_idx)
        {
          let qual_tmpl = env.qualify_type_refs_in_ns(expected_tmpl, struct_owner_ns);
          let expected_ty = qual_tmpl.substitute_type_vars(&generic_bindings);
          let open_js_field = ctx.js_target_mode && matches!(expected_ty.as_ref(), CalcitTypeAnnotation::Dynamic);
          if !open_js_field && !env.is_subtype(val_ty, &expected_ty, ns) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidStructOp,
              format!(
                "struct `{}` field `{field_tag}` expects `{}`, got `{}`",
                def.name,
                expected_ty.to_brief_string(),
                val_ty.to_brief_string()
              ),
            );
          }
        }
      }

      check_where_bounds(ctx, &def.where_bounds, &generic_bindings, &format!("struct `{}`", def.name), errors);

      let synth = if def.generics.is_empty() {
        Arc::new(CalcitTypeAnnotation::StructValue(def.clone()))
      } else {
        let applied: Vec<Arc<CalcitTypeAnnotation>> = def
          .generics
          .iter()
          .map(|g| {
            generic_bindings
              .get(g)
              .cloned()
              .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never))
          })
          .collect();
        Arc::new(CalcitTypeAnnotation::Struct(def.clone(), Arc::new(applied)))
      };
      check_node_annotation(ctx, &format!("struct `{}` construct", def.name), &expr.ty, &synth, true, errors);
      Some(synth)
    }

    TypedExprKind::StructFieldGet {
      target,
      field,
      field_index,
    } => {
      let target_ty = verify_expr(ctx, target, scope, report, errors)?;
      let Some((struct_def, type_args)) = env.resolve_struct(&target_ty, ns) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidStructOp,
          format!(
            "struct field access `{field}` requires a nominal struct target, got `{}`",
            target_ty.to_brief_string()
          ),
        );
        return None;
      };
      let Some(expected_idx) = struct_def.index_of(field.ref_str()) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidStructOp,
          format!("field `{field}` does not exist on struct `{}`", struct_def.name),
        );
        return None;
      };
      if let Some(actual_idx) = field_index
        && *actual_idx != expected_idx
      {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidStructOp,
          format!(
            "struct `{}` field `{field}` has index {expected_idx}, but IR recorded index {actual_idx}",
            struct_def.name
          ),
        );
      }

      let struct_owner_ns = struct_def
        .definition_ref
        .as_deref()
        .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
        .unwrap_or("");
      let raw_field_ty = env.qualify_type_refs_in_ns(struct_def.field_types.get(expected_idx)?, struct_owner_ns);
      let synth = if struct_def.generics.is_empty() || type_args.is_empty() {
        raw_field_ty
      } else {
        let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = struct_def.generics.iter().cloned().zip(type_args).collect();
        raw_field_ty.substitute_type_vars(&bindings)
      };
      check_node_annotation(
        ctx,
        &format!("struct field `{}.{field}`", struct_def.name),
        &expr.ty,
        &synth,
        false,
        errors,
      );
      Some(synth)
    }

    TypedExprKind::StructFieldUpdate { target, updates } => {
      let target_ty = verify_expr(ctx, target, scope, report, errors)?;
      let unfolded_target = env.unfold_type_alias(&target_ty, ns);
      if ctx.allow_decode_dyn && is_any_struct_type(&unfolded_target) {
        for upd in updates {
          let _ = verify_expr(ctx, &upd.value, scope, report, errors);
        }
        return Some(target_ty);
      }
      let Some((struct_def, type_args)) = env.resolve_struct(&target_ty, ns) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidStructOp,
          format!(
            "struct field update requires a nominal struct target, got `{}`",
            target_ty.to_brief_string()
          ),
        );
        return None;
      };

      let bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = struct_def.generics.iter().cloned().zip(type_args).collect();

      for upd in updates {
        let val_ty = verify_expr(ctx, &upd.value, scope, report, errors);
        let Some(expected_idx) = struct_def.index_of(upd.field.ref_str()) else {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidStructOp,
            format!("updated field `{}` does not exist on struct `{}`", upd.field, struct_def.name),
          );
          continue;
        };
        if let Some(actual_idx) = upd.field_index
          && actual_idx != expected_idx
        {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidStructOp,
            format!(
              "struct `{}` field `{}` has index {expected_idx}, but update recorded index {actual_idx}",
              struct_def.name, upd.field
            ),
          );
        }
        if let (Some(raw_field_ty), Some(actual_val_ty)) = (struct_def.field_types.get(expected_idx), val_ty) {
          let struct_owner_ns = struct_def
            .definition_ref
            .as_deref()
            .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
            .unwrap_or("");
          let qual_field_ty = env.qualify_type_refs_in_ns(raw_field_ty, struct_owner_ns);
          let expected_ty = if bindings.is_empty() {
            qual_field_ty
          } else {
            qual_field_ty.substitute_type_vars(&bindings)
          };
          let open_js_field = ctx.js_target_mode && matches!(expected_ty.as_ref(), CalcitTypeAnnotation::Dynamic);
          if !open_js_field && !env.is_subtype(&actual_val_ty, &expected_ty, ns) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidStructOp,
              format!(
                "struct `{}` field `{}` update expects `{}`, got `{}`",
                struct_def.name,
                upd.field,
                expected_ty.to_brief_string(),
                actual_val_ty.to_brief_string()
              ),
            );
          }
        }
      }

      check_node_annotation(
        ctx,
        &format!("struct `{}` field update", struct_def.name),
        &expr.ty,
        &target_ty,
        true,
        errors,
      );
      Some(target_ty)
    }

    TypedExprKind::EnumConstruct {
      enum_def,
      variant,
      variant_index,
      payloads,
    } => {
      let payload_tys: Vec<Option<Arc<CalcitTypeAnnotation>>> =
        payloads.iter().map(|p| verify_expr(ctx, p, scope, report, errors)).collect();

      let Some(def) = enum_def.as_ref() else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidEnumOp,
          format!("anonymous enum construction `:{variant}` without nominal `enum_def` is forbidden in Typed Core"),
        );
        return None;
      };

      // `::` tuples build `calcit.core/AnonymousEnum` values whose variants and payload counts
      // are open; only require every payload to synthesize a closed static type.
      if is_anonymous_enum_def(def) {
        let resolved_payloads: Vec<Arc<CalcitTypeAnnotation>> = payload_tys.into_iter().collect::<Option<Vec<_>>>()?;
        for (idx, payload_ty) in resolved_payloads.iter().enumerate() {
          if !ctx.allow_decode_dyn && contains_dynamic_type(payload_ty) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::DynamicLeakage,
              format!(
                "anonymous enum `:{variant}` payload #{idx} has unsealed dynamic type `{}`",
                payload_ty.to_brief_string()
              ),
            );
          }
        }
        let annotated_is_adhoc = env.resolve_enum(&expr.ty, ns).is_some_and(|(e, _)| is_anonymous_enum_def(&e));
        return Some(if annotated_is_adhoc && !contains_dynamic_type(&expr.ty) {
          expr.ty.clone()
        } else {
          Arc::new(CalcitTypeAnnotation::EnumValue(def.clone()))
        });
      }

      let Some(expected_idx) = def.variants().iter().position(|v| v.tag == *variant) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidEnumOp,
          format!("variant `:{variant}` does not exist on enum `{}`", def.name()),
        );
        return None;
      };
      if let Some(actual_idx) = variant_index
        && *actual_idx != expected_idx
      {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidEnumOp,
          format!(
            "enum `{}` variant `:{variant}` has index {expected_idx}, but IR recorded {actual_idx}",
            def.name()
          ),
        );
      }

      let var_def = &def.variants()[expected_idx];
      if payloads.len() != var_def.arity() {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidEnumOp,
          format!(
            "enum `{}` variant `:{variant}` expects {} payload(s), got {}",
            def.name(),
            var_def.arity(),
            payloads.len()
          ),
        );
        return None;
      }

      let enum_owner_ns = def
        .definition_ref()
        .and_then(|r| r.rsplit_once('/').map(|(n, _)| n))
        .unwrap_or("")
        .to_owned();
      let resolved_payloads: Vec<Arc<CalcitTypeAnnotation>> = payload_tys.into_iter().collect::<Option<Vec<_>>>()?;
      let generic_names: Vec<Arc<str>> = def.generics().to_vec();
      let mut generic_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();

      for (expected_tmpl, actual_payload) in var_def.payload_types().iter().zip(resolved_payloads.iter()) {
        let qual_tmpl = env.qualify_type_refs_in_ns(expected_tmpl, &enum_owner_ns);
        bind_generic_vars(env, &qual_tmpl, actual_payload, &generic_names, &mut generic_bindings, ns);
      }

      for (idx, (expected_tmpl, actual_payload)) in var_def.payload_types().iter().zip(resolved_payloads.iter()).enumerate() {
        let qual_tmpl = env.qualify_type_refs_in_ns(expected_tmpl, &enum_owner_ns);
        let expected_ty = qual_tmpl.substitute_type_vars(&generic_bindings);
        if !env.is_subtype(actual_payload, &expected_ty, ns) {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidEnumOp,
            format!(
              "enum `{}` variant `:{variant}` payload #{idx} expects `{}`, got `{}`",
              def.name(),
              expected_ty.to_brief_string(),
              actual_payload.to_brief_string()
            ),
          );
        }
      }

      check_where_bounds(
        ctx,
        def.where_bounds(),
        &generic_bindings,
        &format!("enum `{}`", def.name()),
        errors,
      );

      let synth = if def.generics().is_empty() {
        Arc::new(CalcitTypeAnnotation::EnumValue(def.clone()))
      } else {
        let applied: Vec<Arc<CalcitTypeAnnotation>> = def
          .generics()
          .iter()
          .map(|g| {
            generic_bindings
              .get(g)
              .cloned()
              .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never))
          })
          .collect();
        Arc::new(CalcitTypeAnnotation::Enum(def.clone(), Arc::new(applied)))
      };
      check_node_annotation(
        ctx,
        &format!("enum `{}` `:{variant}` construct", def.name()),
        &expr.ty,
        &synth,
        true,
        errors,
      );
      // If `expr.ty` supplies concrete arguments for unconstrained `Never` slots (e.g. via `assert-type`), propagate `expr.ty`.
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&synth, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(synth)
      }
    }

    TypedExprKind::Match { scrutinee, enum_def, arms } => {
      verify_match_expr(ctx, expr, scrutinee, enum_def.as_ref(), arms, scope, report, errors)
    }

    TypedExprKind::ListLiteral { elem_ty, elements } => {
      if !ctx.allow_decode_dyn && contains_dynamic_type(elem_ty) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("list literal `elem_ty` `{}` contains `Dynamic`", elem_ty.to_brief_string()),
        );
      }
      let mut resolved_elems = Vec::with_capacity(elements.len());
      for (idx, el) in elements.iter().enumerate() {
        if let Some(el_ty) = verify_expr(ctx, el, scope, report, errors) {
          if !contains_dynamic_type(elem_ty) && !env.is_subtype(&el_ty, elem_ty, ns) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "list literal element #{idx} synthesizes `{}`, expected `{}`",
                el_ty.to_brief_string(),
                elem_ty.to_brief_string()
              ),
            );
          }
          resolved_elems.push(el_ty);
        }
      }
      // `assert-type ([] :id 1) (Tuple Tag Number)` lowers as a `ListLiteral` whose `expr.ty` (or unfolded alias) is `Tuple`.
      let unfolded_expr_ty = env.unfold_type_alias(&expr.ty, ns);
      if let CalcitTypeAnnotation::Tuple(tuple_slots) = unfolded_expr_ty.as_ref()
        && tuple_slots.len() == resolved_elems.len()
        && resolved_elems
          .iter()
          .zip(tuple_slots.iter())
          .all(|(actual, slot)| env.is_subtype(actual, slot, ns))
      {
        return Some(expr.ty.clone());
      }
      let synth = Arc::new(CalcitTypeAnnotation::List(elem_ty.clone()));
      check_node_annotation(ctx, "list literal", &expr.ty, &synth, true, errors);
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&synth, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(synth)
      }
    }

    TypedExprKind::TupleLiteral { elements } => {
      let mut slot_tys = Vec::with_capacity(elements.len());
      for el in elements {
        slot_tys.push(verify_expr(ctx, el, scope, report, errors)?);
      }
      let synth = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slot_tys)));
      check_node_annotation(ctx, "tuple literal", &expr.ty, &synth, true, errors);
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&synth, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(synth)
      }
    }

    TypedExprKind::TupleNth { tuple, index } => {
      let tuple_ty = verify_expr(ctx, tuple, scope, report, errors)?;
      let expanded = env.unfold_type_alias(&tuple_ty, ns);
      let CalcitTypeAnnotation::Tuple(slots) = expanded.as_ref() else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::TypeMismatch,
          format!("tuple projection expects `Tuple`, got `{}`", tuple_ty.to_brief_string()),
        );
        return None;
      };
      let Some(slot_ty) = slots.get(*index) else {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::TypeMismatch,
          format!(
            "tuple projection index {index} out of bounds for `{}` (len {})",
            tuple_ty.to_brief_string(),
            slots.len()
          ),
        );
        return None;
      };
      check_node_annotation(ctx, "tuple projection", &expr.ty, slot_ty, true, errors);
      Some(slot_ty.clone())
    }

    TypedExprKind::SetLiteral { elem_ty, elements } => {
      if !ctx.allow_decode_dyn && contains_dynamic_type(elem_ty) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("set literal `elem_ty` `{}` contains `Dynamic`", elem_ty.to_brief_string()),
        );
      }
      for (idx, el) in elements.iter().enumerate() {
        if let Some(el_ty) = verify_expr(ctx, el, scope, report, errors)
          && !contains_dynamic_type(elem_ty)
          && !env.is_subtype(&el_ty, elem_ty, ns)
        {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "set literal element #{idx} synthesizes `{}`, expected `{}`",
              el_ty.to_brief_string(),
              elem_ty.to_brief_string()
            ),
          );
        }
      }
      let synth = Arc::new(CalcitTypeAnnotation::Set(elem_ty.clone()));
      check_node_annotation(ctx, "set literal", &expr.ty, &synth, true, errors);
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&synth, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(synth)
      }
    }

    TypedExprKind::MapLiteral { key_ty, val_ty, entries } => {
      if !ctx.allow_decode_dyn && (contains_dynamic_type(key_ty) || contains_dynamic_type(val_ty)) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!(
            "map literal carries unsealed dynamic key/value type (`{}`, `{}`)",
            key_ty.to_brief_string(),
            val_ty.to_brief_string()
          ),
        );
      }
      for (idx, (k, v)) in entries.iter().enumerate() {
        if let Some(k_ty) = verify_expr(ctx, k, scope, report, errors)
          && !contains_dynamic_type(key_ty)
          && !env.is_subtype(&k_ty, key_ty, ns)
        {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "map literal entry #{idx} key synthesizes `{}`, expected `{}`",
              k_ty.to_brief_string(),
              key_ty.to_brief_string()
            ),
          );
        }
        if let Some(v_ty) = verify_expr(ctx, v, scope, report, errors)
          && !contains_dynamic_type(val_ty)
          && !env.is_subtype(&v_ty, val_ty, ns)
        {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "map literal entry #{idx} value synthesizes `{}`, expected `{}`",
              v_ty.to_brief_string(),
              val_ty.to_brief_string()
            ),
          );
        }
      }
      let synth = Arc::new(CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone()));
      check_node_annotation(ctx, "map literal", &expr.ty, &synth, true, errors);
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&synth, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(synth)
      }
    }

    TypedExprKind::DynBox { value, trait_def } => {
      let val_ty = verify_expr(ctx, value, scope, report, errors)?;
      if !is_trait_object_safe(trait_def) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!(
            "`dyn:box` requires an object-safe trait, but `{}` mentions non-receiver `Self` or lacks receiver",
            trait_def.name
          ),
        );
      }
      if !env.type_implements_trait(&val_ty, trait_def, ns, &ctx.type_var_bounds) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!(
            "`dyn:box` value of type `{}` does not implement trait `{}`",
            val_ty.to_brief_string(),
            trait_def.name
          ),
        );
      }
      let synth = Arc::new(CalcitTypeAnnotation::DynTrait(trait_def.clone()));
      check_node_annotation(ctx, "`dyn:box`", &expr.ty, &synth, false, errors);
      Some(synth)
    }

    TypedExprKind::AnyBox {
      value,
      type_key,
      type_hash,
    } => {
      let val_ty = verify_expr(ctx, value, scope, report, errors)?;
      let effective_val_ty = if !contains_dynamic_type(&value.ty) && env.is_subtype(&val_ty, &value.ty, ns) {
        &value.ty
      } else {
        &val_ty
      };
      match env.canonical_type_key(effective_val_ty, ns) {
        Err(err) => {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidAnyOp,
            format!("`any:box` requires a closed monomorphic `Typeable` operand: {}", err.message),
          );
        }
        Ok(expected_key) => {
          if type_key.is_empty() {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              "`any:box` is missing compile-time canonical `type_key`",
            );
          } else if type_key.as_ref() != expected_key {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              format!("`any:box` type_key `{type_key}` disagrees with operand canonical key `{expected_key}`"),
            );
          } else if canonical_type_hash(type_key) != *type_hash {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              format!(
                "`any:box` type_hash {type_hash:#x} disagrees with FNV-1a hash of `{type_key}` ({:#x})",
                canonical_type_hash(type_key)
              ),
            );
          }
        }
      }

      if !matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Any) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidAnyOp,
          format!("`any:box` must produce type `Any`, got `{}`", expr.ty.to_brief_string()),
        );
      }
      Some(Arc::new(CalcitTypeAnnotation::Any))
    }

    TypedExprKind::AnyDowncast {
      boxed,
      target_ty,
      type_key,
      type_hash,
    } => {
      if contains_dynamic_type(target_ty) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::DynamicLeakage,
          format!("`any:downcast` target type `{}` contains `Dynamic`", target_ty.to_brief_string()),
        );
      }
      let boxed_ty = verify_expr(ctx, boxed, scope, report, errors)?;
      if !env.is_subtype(&boxed_ty, &CalcitTypeAnnotation::Any, ns) {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::InvalidAnyOp,
          format!("`any:downcast` operand must synthesize `Any`, got `{}`", boxed_ty.to_brief_string()),
        );
      }

      match env.canonical_type_key(target_ty, ns) {
        Err(err) => {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidAnyOp,
            format!(
              "`any:downcast` target type `{}` is not closed/monomorphic: {}",
              target_ty.to_brief_string(),
              err.message
            ),
          );
        }
        Ok(expected_key) => {
          if type_key.is_empty() {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              "`any:downcast` is missing compile-time canonical `type_key`",
            );
          } else if type_key.as_ref() != expected_key {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              format!("`any:downcast` type_key `{type_key}` disagrees with target canonical key `{expected_key}`"),
            );
          } else if canonical_type_hash(type_key) != *type_hash {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              format!(
                "`any:downcast` type_hash {type_hash:#x} disagrees with FNV-1a hash of `{type_key}` ({:#x})",
                canonical_type_hash(type_key)
              ),
            );
          }
        }
      }

      match extract_core_option_payload(env, &expr.ty, ns) {
        None => {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::InvalidAnyOp,
            format!(
              "`any:downcast` must return `calcit.core/Option<{}>`, got non-Option type `{}`",
              target_ty.to_brief_string(),
              expr.ty.to_brief_string()
            ),
          );
        }
        Some(inner_opt_ty) => {
          if !env.types_equivalent(inner_opt_ty, target_ty, ns) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::InvalidAnyOp,
              format!(
                "`any:downcast` Option payload `{}` does not match target type `{}`",
                inner_opt_ty.to_brief_string(),
                target_ty.to_brief_string()
              ),
            );
          }
        }
      }

      Some(core_option_type(target_ty.clone()))
    }

    TypedExprKind::Lambda(func) => {
      let lambda_owner = format!("{owner}/<lambda>");
      let lambda_allow_decode = ctx.allow_decode_dyn || (ctx.js_target_mode && fn_has_static_decode_boundary(env, ns, &expr.ty, func));
      let mut lambda_bounds = ctx.type_var_bounds.clone();
      let expr_fn_sig = env.resolve_to_fn(&expr.ty, ns);
      if let Some(sig) = &expr_fn_sig {
        for bound in sig.where_bounds.iter() {
          lambda_bounds.insert(Arc::from(canonical_type_var_name(&bound.name)), bound.traits.to_vec());
        }
      }
      let body_type = verify_typed_fn(
        env,
        ns,
        &lambda_owner,
        func,
        scope,
        lambda_bounds,
        ctx.js_target_mode,
        lambda_allow_decode,
        ctx.allow_decode_dyn,
        report,
        errors,
      );
      let mut synth = fn_type_from_typed_fn(func);
      if let Some(body_type) = body_type
        && matches!(body_type.as_ref(), CalcitTypeAnnotation::Never)
        && let CalcitTypeAnnotation::Fn(sig) = synth.as_ref()
      {
        let mut narrowed = sig.as_ref().clone();
        narrowed.return_type = body_type;
        synth = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(narrowed)));
      }

      // A first-class builtin proc lowers to a lambda forwarding every parameter to the proc;
      // it accepts the proc's runtime arity (e.g. `trim` with an optional trailing argument).
      if let Some(arity) = proc_forwarder_arity(func)
        && let CalcitTypeAnnotation::Fn(synth_sig) = synth.as_ref()
      {
        let mut widened = synth_sig.as_ref().clone();
        widened.runtime_arity = Some(arity);
        synth = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(widened)));
      }
      if let Some(annot_sig) = &expr_fn_sig
        && !annot_sig.generics.is_empty()
        && let CalcitTypeAnnotation::Fn(synth_sig) = synth.as_ref()
      {
        let mut enriched = synth_sig.as_ref().clone();
        enriched.generics = annot_sig.generics.clone();
        enriched.where_bounds = annot_sig.where_bounds.clone();
        enriched.features = annot_sig.features.clone();
        synth = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(enriched)));
      }
      if !lambda_allow_decode {
        check_node_annotation(ctx, "lambda", &expr.ty, &synth, false, errors);
      }
      Some(synth)
    }

    TypedExprKind::ResetRef { target, value } => {
      let target_ty = verify_expr(ctx, target, scope, report, errors)?;
      let val_ty = verify_expr(ctx, value, scope, report, errors)?;
      let unfolded_target = env.unfold_type_alias(&target_ty, ns);
      if matches!(unfolded_target.as_ref(), CalcitTypeAnnotation::Never)
        || matches!(env.unfold_type_alias(&val_ty, ns).as_ref(), CalcitTypeAnnotation::Never)
      {
        let never = Arc::new(CalcitTypeAnnotation::Never);
        check_node_annotation(ctx, "`reset!`", &expr.ty, &never, true, errors);
        return Some(never);
      }
      match unfolded_target.as_ref() {
        CalcitTypeAnnotation::Ref(inner_ty, _) => {
          if !env.is_subtype(&val_ty, inner_ty, ns) {
            push_err(
              errors,
              owner,
              CoreLintErrorKind::TypeMismatch,
              format!(
                "`reset!` value of type `{}` is not assignable to `Ref<{}>`",
                val_ty.to_brief_string(),
                inner_ty.to_brief_string()
              ),
            );
          }
        }
        _ => {
          push_err(
            errors,
            owner,
            CoreLintErrorKind::TypeMismatch,
            format!("`reset!` target must have type `Ref<T>`, got `{}`", target_ty.to_brief_string()),
          );
        }
      }
      check_node_annotation(ctx, "`reset!`", &expr.ty, &val_ty, true, errors);
      if !contains_dynamic_type(&expr.ty) && env.is_subtype(&val_ty, &expr.ty, ns) {
        Some(expr.ty.clone())
      } else {
        Some(val_ty)
      }
    }

    TypedExprKind::JsHostBoundary(op) => {
      if !ctx.js_target_mode {
        push_err(
          errors,
          owner,
          CoreLintErrorKind::JsHostBoundary,
          "`JsHostBoundary` expression belongs to `:js-ffi` and is rejected in portable Static Core",
        );
      }
      op.for_each_child(|child| {
        let _ = verify_expr(ctx, child, scope, report, errors);
      });
      if ctx.js_target_mode && (!contains_dynamic_type(&expr.ty) || ctx.allow_decode_dyn) {
        Some(expr.ty.clone())
      } else {
        None
      }
    }
  }
}

pub(super) fn check_node_annotation(
  ctx: &FnVerifyCtx<'_, '_>,
  site: &str,
  annotated: &Arc<CalcitTypeAnnotation>,
  synthesized: &Arc<CalcitTypeAnnotation>,
  allow_partial_never_join: bool,
  errors: &mut Vec<CoreLintError>,
) {
  if contains_dynamic_type(annotated) {
    return;
  }
  if contains_dynamic_type(synthesized) {
    if !ctx.allow_decode_dyn {
      push_err(
        errors,
        ctx.owner,
        CoreLintErrorKind::DynamicLeakage,
        format!(
          "{site} synthesizes unsealed dynamic type `{}` despite static annotation `{}`",
          synthesized.to_brief_string(),
          annotated.to_brief_string()
        ),
      );
    }
    return;
  }
  if matches!(annotated.as_ref(), CalcitTypeAnnotation::Never) && !matches!(synthesized.as_ref(), CalcitTypeAnnotation::Never) {
    push_err(
      errors,
      ctx.owner,
      CoreLintErrorKind::TypeMismatch,
      format!(
        "{site} is annotated as `Never`, but bottom-up synthesis yields `{}`",
        synthesized.to_brief_string()
      ),
    );
    return;
  }

  if ctx.env.is_subtype(synthesized, annotated, ctx.ns) {
    return;
  }

  // `typed_ir` records the first arm's `Enum(Result, [T, Never])` on `If`/`Match` when a
  // later arm constructs `Enum(Result, [Never, E])`; allow `annotated <: synthesized` only
  // when `annotated` differs strictly by an unconstructed `Never` type argument.
  if allow_partial_never_join && has_never_type_arg(annotated) && ctx.env.is_subtype(annotated, synthesized, ctx.ns) {
    return;
  }

  push_err(
    errors,
    ctx.owner,
    CoreLintErrorKind::TypeMismatch,
    format!(
      "{site} synthesizes `{}`, which disagrees with node annotation `{}`",
      synthesized.to_brief_string(),
      annotated.to_brief_string()
    ),
  );
}

pub(super) fn check_recur_args(
  ctx: &FnVerifyCtx<'_, '_>,
  target_fn: &TypedFn,
  arg_tys: &[Option<Arc<CalcitTypeAnnotation>>],
  errors: &mut Vec<CoreLintError>,
) {
  let fixed = target_fn.params.len();
  match &target_fn.rest_param {
    None => {
      if arg_tys.len() != fixed {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("`recur` expects {fixed} argument(s), got {}", arg_tys.len()),
        );
        return;
      }
      for (idx, (maybe_arg, param)) in arg_tys.iter().zip(target_fn.params.iter()).enumerate() {
        if let Some(arg_ty) = maybe_arg
          && !contains_dynamic_type(&param.ty)
          && !ctx.env.is_subtype(arg_ty, &param.ty, ctx.ns)
        {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`recur` argument #{idx} synthesizes `{}`, expected parameter `{}` type `{}`",
              arg_ty.to_brief_string(),
              param.sym,
              param.ty.to_brief_string()
            ),
          );
        }
      }
    }
    Some(rest_param) => {
      if arg_tys.len() < fixed {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::ArityMismatch,
          format!("`recur` expects at least {fixed} argument(s), got {}", arg_tys.len()),
        );
        return;
      }
      for (idx, (maybe_arg, param)) in arg_tys[..fixed].iter().zip(target_fn.params.iter()).enumerate() {
        if let Some(arg_ty) = maybe_arg
          && !contains_dynamic_type(&param.ty)
          && !ctx.env.is_subtype(arg_ty, &param.ty, ctx.ns)
        {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`recur` argument #{idx} synthesizes `{}`, expected parameter `{}` type `{}`",
              arg_ty.to_brief_string(),
              param.sym,
              param.ty.to_brief_string()
            ),
          );
        }
      }
      let rest_elem = match rest_param.ty.as_ref() {
        CalcitTypeAnnotation::List(inner) => inner.as_ref(),
        other => other,
      };
      if arg_tys.len() == fixed + 1
        && let Some(single_rest) = &arg_tys[fixed]
        && ctx.env.is_subtype(single_rest, &rest_param.ty, ctx.ns)
      {
        return;
      }
      for (offset, maybe_extra) in arg_tys[fixed..].iter().enumerate() {
        if let Some(extra_ty) = maybe_extra
          && !contains_dynamic_type(rest_elem)
          && !ctx.env.is_subtype(extra_ty, rest_elem, ctx.ns)
        {
          push_err(
            errors,
            ctx.owner,
            CoreLintErrorKind::TypeMismatch,
            format!(
              "`recur` variadic argument #{} synthesizes `{}`, expected `{}`",
              fixed + offset,
              extra_ty.to_brief_string(),
              rest_elem.to_brief_string()
            ),
          );
        }
      }
    }
  }
}
