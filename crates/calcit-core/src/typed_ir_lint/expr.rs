//! Bottom-up expression synthesis, type preservation, annotation checking,
//! and tail-recursion (`recur`) verification.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CORE_NS, CalcitTypeAnnotation, canonical_type_hash};
use crate::typed_ir::{TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedTypeValue};

use super::calls::{CallLintArgs, lookup_global_value_type, proc_forwarder_arity, verify_direct_call};
use super::defs::{FnVerifyCtx, LocalScope, insert_where_bounds, verify_typed_fn};
use super::env::{CoreLintEnv, def_owner_ns};
use super::generics::{bind_generic_vars, check_where_bounds};
use super::match_check::verify_match_expr;
use super::methods::{check_fn_signature_call, lookup_trait_method_type, verify_method_call, verify_specialized_trait_method_call};
use super::narrowing::{
  bind_fresh_local, canonical_type_predicate_call, extract_typeof_tag_guard, join_branches_with_decode_fallback, narrow_scopes_for_if,
  unwrap_negated_cond,
};
use super::procs::verify_proc_call;
use super::subtype::{
  contains_dynamic_type, core_option_type, extract_core_option_payload, fn_has_static_decode_boundary, fn_type_from_typed_fn,
  has_never_type_arg, is_trait_object_safe, same_struct_identity,
};
use super::{CoreLintError, CoreLintErrorKind, CoreLintReport};

fn verify_exprs(
  ctx: &FnVerifyCtx<'_, '_>,
  exprs: &[TypedExpr],
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  exprs.iter().map(|e| verify_expr(ctx, e, scope, report, errors)).collect()
}

pub(super) fn verify_seq(
  ctx: &FnVerifyCtx<'_, '_>,
  exprs: &[TypedExpr],
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if exprs.is_empty() {
    return Some(Arc::new(CalcitTypeAnnotation::Unit));
  }
  exprs.iter().fold(None, |_, item| verify_expr(ctx, item, scope, report, errors))
}

pub(super) fn finish_annotated(
  ctx: &FnVerifyCtx<'_, '_>,
  site: &str,
  annotated: &Arc<CalcitTypeAnnotation>,
  synth: Arc<CalcitTypeAnnotation>,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  check_node_annotation(ctx, site, annotated, &synth, true, errors);
  Some(prefer_annotated_if_subtype(ctx, annotated, synth))
}

fn resolve_struct_field_ty(
  ctx: &FnVerifyCtx<'_, '_>,
  struct_def: &crate::calcit::CalcitStructDef,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  field: &EdnTag,
  field_index: Option<usize>,
  missing_prefix: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let Some(expected_idx) = struct_def.index_of(field.ref_str()) else {
    ctx.struct_err(
      errors,
      format!("{missing_prefix} `{field}` does not exist on struct `{}`", struct_def.name),
    );
    return None;
  };
  check_recorded_index(
    ctx,
    CoreLintErrorKind::InvalidStructOp,
    &format!("struct `{}` field `{field}`", struct_def.name),
    expected_idx,
    field_index,
    errors,
  );
  Some(qualify_and_subst(
    ctx.env,
    def_owner_ns(struct_def.definition_ref.as_deref()),
    struct_def.field_types.get(expected_idx)?,
    bindings,
  ))
}

fn instantiate_nominal_generics(
  generics: &[Arc<str>],
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> Vec<Arc<CalcitTypeAnnotation>> {
  generics
    .iter()
    .map(|g| bindings.get(g).cloned().unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never)))
    .collect()
}

#[allow(clippy::too_many_arguments)]
fn verify_collection_elements(
  ctx: &FnVerifyCtx<'_, '_>,
  kind: &str,
  elem_ty: &Arc<CalcitTypeAnnotation>,
  elements: &[TypedExpr],
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Vec<Arc<CalcitTypeAnnotation>> {
  ctx.check_no_dynamic(errors, elem_ty, ctx.allow_decode_dyn, &format!("{kind} literal `elem_ty`"));
  let mut resolved = Vec::with_capacity(elements.len());
  for (idx, el) in elements.iter().enumerate() {
    if let Some(el_ty) = verify_expr(ctx, el, scope, report, errors) {
      if !contains_dynamic_type(elem_ty) {
        ctx.check_subtype_desc(errors, &el_ty, elem_ty, &format!("{kind} literal element #{idx}"));
      }
      resolved.push(el_ty);
    }
  }
  resolved
}

pub(super) fn eval_static_type_predicate(ctx: &FnVerifyCtx<'_, '_>, cond: &TypedExpr, scope: &LocalScope) -> Option<bool> {
  if let TypedExprKind::Literal(TypedLiteral::Bool(b)) = &cond.kind {
    return Some(*b);
  }
  if let Some(inner) = unwrap_negated_cond(cond) {
    return eval_static_type_predicate(ctx, inner, scope).map(|b| !b);
  }
  let (sym, idx, tag) = if let Some(hit) = extract_typeof_tag_guard(cond) {
    hit
  } else {
    let (pred_name, target_expr) = canonical_type_predicate_call(cond)?;
    let TypedExprKind::Local { sym, idx } = &target_expr.kind else {
      return None;
    };
    let tag = pred_name.strip_suffix('?')?;
    if !matches!(
      tag,
      "list" | "string" | "number" | "map" | "set" | "nil" | "bool" | "tag" | "symbol" | "fn"
    ) {
      return None;
    }
    (sym, *idx, tag)
  };
  let bound_ty = scope.get(&(sym.clone(), idx))?;
  let actual_tag = match ctx.env.unfold_type_alias(bound_ty, ctx.ns).as_ref() {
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
    CalcitTypeAnnotation::Struct(_, _) => "struct",
    CalcitTypeAnnotation::Enum(_, _) => "enum",
    _ => return None,
  };
  Some(actual_tag == tag)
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
    return verify_expr_in_case(
      ctx,
      if decided { then_branch } else { else_branch },
      if decided { &then_scope } else { &else_scope },
      report,
      errors,
    );
  }
  verify_expr(ctx, expr, scope, report, errors)
}

fn ret_or_never(args: &[Arc<CalcitTypeAnnotation>], ret: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  if args.iter().any(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Never)) {
    Arc::new(CalcitTypeAnnotation::Never)
  } else {
    ret
  }
}

pub(super) fn qualify_and_subst(
  env: &CoreLintEnv<'_>,
  owner_ns: &str,
  raw_ty: &Arc<CalcitTypeAnnotation>,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> Arc<CalcitTypeAnnotation> {
  let qualified = env.qualify_type_refs_in_ns(raw_ty, owner_ns);
  if bindings.is_empty() {
    qualified
  } else {
    qualified.substitute_type_vars(bindings)
  }
}

pub(super) fn check_recorded_index(
  ctx: &FnVerifyCtx<'_, '_>,
  kind: CoreLintErrorKind,
  subject: &str,
  expected: usize,
  actual: Option<usize>,
  errors: &mut Vec<CoreLintError>,
) {
  if let Some(actual_idx) = actual
    && actual_idx != expected
  {
    ctx.err(
      errors,
      kind,
      format!("{subject} has index {expected}, but IR recorded {actual_idx}"),
    );
  }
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
  for err in &mut errors[err_start..] {
    if err.location.is_none() {
      if let Some(loc) = direct_loc {
        err.location = Some(loc.clone());
      } else {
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
  let (env, ns, owner) = (ctx.env, ctx.ns, ctx.owner);

  ctx.check_no_dynamic(errors, &expr.ty, ctx.allow_decode_dyn, "expression");

  match &expr.kind {
    TypedExprKind::Opaque(raw) => {
      ctx.err(
        errors,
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
        ctx.err(
          errors,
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
        ctx.err(
          errors,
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
        TypedTypeValue::Trait(t) => Arc::new(CalcitTypeAnnotation::trait_bound(t.clone())),
        TypedTypeValue::Impl(i) => Arc::new(CalcitTypeAnnotation::ImplDef(i.clone())),
      };
      check_node_annotation(ctx, "type value", &expr.ty, &synth, false, errors);
      Some(synth)
    }

    TypedExprKind::Let { binding, init, body } => {
      ctx.check_no_dynamic(
        errors,
        &binding.ty,
        ctx.allow_decode_dyn,
        &format!("`let` binding `{}`", binding.sym),
      );
      let init_ty = verify_expr(ctx, init, scope, report, errors);
      let unannotated_decode_let = ctx.allow_decode_dyn && matches!(binding.ty.as_ref(), CalcitTypeAnnotation::Never);
      if let Some(actual_init) = &init_ty
        && !contains_dynamic_type(&binding.ty)
        && !unannotated_decode_let
      {
        ctx.check_subtype_desc(
          errors,
          actual_init,
          &binding.ty,
          &format!("`let` binding `{}` initializer", binding.sym),
        );
      }
      let mut inner_scope = scope.clone();
      let proven_diverging_fn = init_ty
        .as_ref()
        .and_then(|ty| env.resolve_to_fn(ty, ns))
        .is_some_and(|sig| matches!(sig.return_type.as_ref(), CalcitTypeAnnotation::Never));
      let refine_binding = proven_diverging_fn
        || matches!(
          binding.ty.as_ref(),
          CalcitTypeAnnotation::OpenFamily(
            crate::calcit::OpenTypeFamily::TraitDef
              | crate::calcit::OpenTypeFamily::StructDef
              | crate::calcit::OpenTypeFamily::EnumDef
              | crate::calcit::OpenTypeFamily::ImplDef
          )
        );
      let scope_binding_ty = match &init_ty {
        Some(actual_init) if unannotated_decode_let => actual_init.clone(),
        Some(actual_init) if refine_binding && !contains_dynamic_type(actual_init) && env.is_subtype(actual_init, &binding.ty, ns) => {
          actual_init.clone()
        }
        _ => binding.ty.clone(),
      };
      bind_fresh_local(&mut inner_scope, &binding.sym, binding.idx, scope_binding_ty);
      let body_ty = verify_seq(ctx, body, &inner_scope, report, errors)?;
      check_node_annotation(ctx, "`let` expression", &expr.ty, &body_ty, true, errors);
      Some(body_ty)
    }

    TypedExprKind::Do(items) => {
      let synth = verify_seq(ctx, items, scope, report, errors)?;
      let (site, allow_partial) = if items.is_empty() {
        ("empty `do`", false)
      } else {
        ("`do` block", true)
      };
      check_node_annotation(ctx, site, &expr.ty, &synth, allow_partial, errors);
      Some(synth)
    }

    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      if let Some(cond_ty) = verify_expr(ctx, cond, scope, report, errors) {
        ctx.check_subtype_desc(errors, &cond_ty, &CalcitTypeAnnotation::Bool, "`if` condition");
      }
      let (then_scope, else_scope) = narrow_scopes_for_if(ctx, cond, scope);
      let (t1, t2) = (
        verify_expr(ctx, then_branch, &then_scope, report, errors),
        verify_expr(ctx, else_branch, &else_scope, report, errors),
      );
      let (Some(t1), Some(t2)) = (t1, t2) else { return None };
      let Some(joined) = join_branches_with_decode_fallback(ctx, &expr.ty, &t1, &t2) else {
        ctx.type_err(
          errors,
          format!(
            "incompatible `if` branch types: then synthesizes `{}`, else synthesizes `{}`",
            t1.to_brief_string(),
            t2.to_brief_string()
          ),
        );
        return None;
      };
      finish_annotated(ctx, "`if` expression", &expr.ty, joined, errors)
    }

    TypedExprKind::Recur(args) => {
      let arg_tys: Vec<_> = args.iter().map(|a| verify_expr(ctx, a, scope, report, errors)).collect();
      let Some(target_fn) = ctx.recur_target else {
        ctx.err(
          errors,
          CoreLintErrorKind::InvalidRecur,
          "`recur` used outside of a function or lambda body",
        );
        return None;
      };
      check_recur_args(ctx, target_fn, &arg_tys, errors);
      if !matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Never) {
        ctx.err(
          errors,
          CoreLintErrorKind::InvalidRecur,
          format!("`recur` node must have type `Never`, got `{}`", expr.ty.to_brief_string()),
        );
      }
      Some(Arc::new(CalcitTypeAnnotation::Never))
    }

    TypedExprKind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      let inline_try_body = callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&try-catch";
      let checked_js_conv = ctx.js_target_mode
        && callee_ns.as_ref() == CORE_NS
        && matches!(callee_def.as_ref(), "decode-map-as" | "try-decode-map-as")
        && !contains_dynamic_type(&expr.ty);
      let arg_tys = args
        .iter()
        .enumerate()
        .map(|(idx, arg)| {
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
          if checked_js_conv
            && idx == 0
            && let TypedExprKind::JsHostBoundary(
              op @ (crate::typed_ir::TypedJsHostOp::ToCalcitData { .. } | crate::typed_ir::TypedJsHostOp::ExtractCirruEdn { .. }),
            ) = &arg.kind
          {
            report.expressions_checked += 1;
            let mut valid = true;
            op.for_each_child(|c| valid &= verify_expr(ctx, c, scope, report, errors).is_some());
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
      let resolved_args = verify_exprs(ctx, args, scope, report, errors)?;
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
      let ret_ty = ret_or_never(&resolved_args, ret_ty);
      check_node_annotation(ctx, &label, &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::CallDynamic { callee, args } => {
      let callee_ty = verify_expr(ctx, callee, scope, report, errors)?;
      let resolved_args = verify_exprs(ctx, args, scope, report, errors)?;
      let unfolded = env.unfold_type_alias(&callee_ty, ns);
      let is_open_fn = matches!(unfolded.as_ref(), CalcitTypeAnnotation::DynFn)
        && matches!(&callee.kind, TypedExprKind::Local { sym, idx } if scope.contains_key(&(Arc::from(format!("#narrowed_open_fn:{sym}")), *idx)));
      if ctx.allow_decode_dyn
        && (matches!(unfolded.as_ref(), CalcitTypeAnnotation::Dynamic)
          || (ctx.js_target_mode && matches!(unfolded.as_ref(), CalcitTypeAnnotation::JsObject))
          || is_open_fn)
      {
        return Some(ret_or_never(&resolved_args, Arc::new(CalcitTypeAnnotation::Dynamic)));
      }
      let Some(fn_sig) = env.resolve_to_fn(&callee_ty, ns) else {
        let is_js_host = matches!(unfolded.as_ref(), CalcitTypeAnnotation::JsObject)
          || env
            .resolve_struct(unfolded.as_ref(), ns)
            .is_some_and(|(s, _)| s.definition_ref.as_deref() == Some("calcit.core/JsCallable"));
        let hint = if is_js_host {
          " (narrow JS host functions with `js-cast` / `try-js-cast` to a closed `Fn` signature inside a `:features :js-ffi` adapter, or declare a `defexternal` host trait / `:ffi :js` binding)"
        } else {
          ""
        };
        ctx.type_err(
          errors,
          format!(
            "dynamic call target must have a closed `Fn` type, got `{}`{hint}",
            callee_ty.to_brief_string()
          ),
        );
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
      let ret_ty = ret_or_never(&resolved_args, ret_ty);
      check_node_annotation(ctx, "higher-order function call", &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::CallMethod { receiver, method, args } => {
      let recv_ty = verify_expr(ctx, receiver, scope, report, errors)?;
      let resolved_args = verify_exprs(ctx, args, scope, report, errors)?;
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
      let resolved_args = verify_exprs(ctx, args, scope, report, errors)?;
      let Some(target_trait) = trait_def
        .clone()
        .or_else(|| trait_ref_ty.as_ref().and_then(|t| env.resolve_trait(t, ns)))
      else {
        ctx.trait_err(
          errors,
          format!("`&trait-call` for `:{method}` could not resolve target trait definition"),
        );
        return None;
      };
      if !env.type_implements_trait(&recv_ty, &target_trait, ns, &ctx.type_var_bounds) {
        ctx.trait_err(
          errors,
          format!(
            "receiver of type `{}` does not implement trait `{}` in `&trait-call :{method}`",
            recv_ty.to_brief_string(),
            target_trait.name
          ),
        );
      }
      let Some(method_ty) = lookup_trait_method_type(&target_trait, method.ref_str()) else {
        ctx.trait_err(
          errors,
          format!("method `:{method}` does not exist on trait `{}`", target_trait.name),
        );
        return None;
      };
      let Some(method_sig) = env.resolve_to_fn(&method_ty, ns) else {
        ctx.trait_err(
          errors,
          format!(
            "trait `{}` member `:{method}` does not have a callable `Fn` signature",
            target_trait.name
          ),
        );
        return None;
      };
      let label = format!("trait call `{}/{}`", target_trait.name, method);
      let ret_ty =
        verify_specialized_trait_method_call(ctx, &method_sig, &recv_ty, &resolved_args, &expr.ty, true, false, &label, errors)?;
      check_node_annotation(ctx, &label, &expr.ty, &ret_ty, true, errors);
      Some(ret_ty)
    }

    TypedExprKind::StructConstruct { struct_def, fields } => {
      let field_tys: Vec<_> = fields
        .iter()
        .map(|(tag, val)| (tag, verify_expr(ctx, val, scope, report, errors)))
        .collect();
      let Some(def) = struct_def.as_ref() else {
        ctx.struct_err(
          errors,
          "anonymous struct construction without nominal `struct_def` is forbidden in Typed Core",
        );
        return None;
      };
      let struct_owner_ns = def_owner_ns(def.definition_ref.as_deref());
      let (mut seen_fields, mut generic_bindings) = (HashSet::<EdnTag>::new(), HashMap::new());
      for (field_tag, maybe_val_ty) in &field_tys {
        if !seen_fields.insert((*field_tag).clone()) {
          ctx.struct_err(
            errors,
            format!("duplicate field `{field_tag}` in `{}` struct construction", def.name),
          );
          continue;
        }
        let Some(field_idx) = def.index_of(field_tag.ref_str()) else {
          ctx.struct_err(errors, format!("unknown field `{field_tag}` in struct `{}`", def.name));
          continue;
        };
        if let (Some(expected_tmpl), Some(val_ty)) = (def.field_types.get(field_idx), maybe_val_ty) {
          bind_generic_vars(
            env,
            &env.qualify_type_refs_in_ns(expected_tmpl, struct_owner_ns),
            val_ty,
            &def.generics,
            &mut generic_bindings,
            ns,
          );
        }
      }
      for (idx, required_field) in def.fields.iter().enumerate() {
        if !seen_fields.contains(required_field) && def.field_default(idx).is_none() {
          ctx.struct_err(
            errors,
            format!("missing required field `{required_field}` in struct `{}`", def.name),
          );
        }
      }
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
          let expected_ty = qualify_and_subst(env, struct_owner_ns, expected_tmpl, &generic_bindings);
          if !(ctx.js_target_mode && matches!(expected_ty.as_ref(), CalcitTypeAnnotation::Dynamic))
            && !env.is_subtype(val_ty, &expected_ty, ns)
          {
            ctx.struct_err(
              errors,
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
      let synth = Arc::new(CalcitTypeAnnotation::Struct(
        def.clone(),
        Arc::new(instantiate_nominal_generics(&def.generics, &generic_bindings)),
      ));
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
        ctx.struct_err(
          errors,
          format!(
            "struct field access `{field}` requires a nominal struct target, got `{}`",
            target_ty.to_brief_string()
          ),
        );
        return None;
      };
      let bindings: HashMap<_, _> = struct_def.generics.iter().cloned().zip(type_args).collect();
      let synth = resolve_struct_field_ty(ctx, &struct_def, &bindings, field, *field_index, "field", errors)?;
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
      if ctx.allow_decode_dyn && env.unfold_type_alias(&target_ty, ns).is_any_struct_family() {
        for upd in updates {
          let _ = verify_expr(ctx, &upd.value, scope, report, errors);
        }
        return Some(target_ty);
      }
      let Some((struct_def, type_args)) = env.resolve_struct(&target_ty, ns) else {
        ctx.struct_err(
          errors,
          format!(
            "struct field update requires a nominal struct target, got `{}`",
            target_ty.to_brief_string()
          ),
        );
        return None;
      };
      let bindings: HashMap<_, _> = struct_def.generics.iter().cloned().zip(type_args).collect();
      for upd in updates {
        let val_ty = verify_expr(ctx, &upd.value, scope, report, errors);
        let Some(expected_ty) =
          resolve_struct_field_ty(ctx, &struct_def, &bindings, &upd.field, upd.field_index, "updated field", errors)
        else {
          continue;
        };
        if let Some(actual_val_ty) = val_ty
          && !(ctx.js_target_mode && matches!(expected_ty.as_ref(), CalcitTypeAnnotation::Dynamic))
          && !env.is_subtype(&actual_val_ty, &expected_ty, ns)
        {
          ctx.struct_err(
            errors,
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
      let payload_tys: Vec<_> = payloads.iter().map(|p| verify_expr(ctx, p, scope, report, errors)).collect();
      let Some(def) = enum_def.as_ref() else {
        ctx.enum_err(
          errors,
          format!("anonymous enum construction `:{variant}` without nominal `enum_def` is forbidden in Typed Core"),
        );
        return None;
      };
      if CalcitTypeAnnotation::is_anonymous_enum_def(def) {
        let resolved: Vec<_> = payload_tys.into_iter().collect::<Option<Vec<_>>>()?;
        for (idx, pt) in resolved.iter().enumerate() {
          ctx.check_no_dynamic(
            errors,
            pt,
            ctx.allow_decode_dyn,
            &format!("anonymous enum `:{variant}` payload #{idx}"),
          );
        }
        let annotated_adhoc = env
          .resolve_enum(&expr.ty, ns)
          .is_some_and(|(e, _)| CalcitTypeAnnotation::is_anonymous_enum_def(&e));
        return Some(if annotated_adhoc && !contains_dynamic_type(&expr.ty) {
          expr.ty.clone()
        } else {
          Arc::new(CalcitTypeAnnotation::enum_type(def.clone()))
        });
      }
      let Some(expected_idx) = def.variants().iter().position(|v| v.tag == *variant) else {
        ctx.enum_err(errors, format!("variant `:{variant}` does not exist on enum `{}`", def.name()));
        return None;
      };
      check_recorded_index(
        ctx,
        CoreLintErrorKind::InvalidEnumOp,
        &format!("enum `{}` variant `:{variant}`", def.name()),
        expected_idx,
        *variant_index,
        errors,
      );
      let var_def = &def.variants()[expected_idx];
      if payloads.len() != var_def.arity() {
        ctx.enum_err(
          errors,
          format!(
            "enum `{}` variant `:{variant}` expects {} payload(s), got {}",
            def.name(),
            var_def.arity(),
            payloads.len()
          ),
        );
        return None;
      }
      let enum_owner_ns = def_owner_ns(def.definition_ref().map(AsRef::as_ref)).to_owned();
      let resolved: Vec<_> = payload_tys.into_iter().collect::<Option<Vec<_>>>()?;
      let mut generic_bindings = HashMap::new();
      for (expected_tmpl, actual_payload) in var_def.payload_types().iter().zip(resolved.iter()) {
        bind_generic_vars(
          env,
          &env.qualify_type_refs_in_ns(expected_tmpl, &enum_owner_ns),
          actual_payload,
          def.generics(),
          &mut generic_bindings,
          ns,
        );
      }
      for (idx, (expected_tmpl, actual_payload)) in var_def.payload_types().iter().zip(resolved.iter()).enumerate() {
        let expected_ty = qualify_and_subst(env, &enum_owner_ns, expected_tmpl, &generic_bindings);
        if !env.is_subtype(actual_payload, &expected_ty, ns) {
          ctx.enum_err(
            errors,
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
      let synth = Arc::new(CalcitTypeAnnotation::Enum(
        def.clone(),
        Arc::new(instantiate_nominal_generics(def.generics(), &generic_bindings)),
      ));
      finish_annotated(
        ctx,
        &format!("enum `{}` `:{variant}` construct", def.name()),
        &expr.ty,
        synth,
        errors,
      )
    }

    TypedExprKind::Match { scrutinee, enum_def, arms } => {
      verify_match_expr(ctx, expr, scrutinee, enum_def.as_ref(), arms, scope, report, errors)
    }

    TypedExprKind::ListLiteral { elem_ty, elements } => {
      let resolved_elems = verify_collection_elements(ctx, "list", elem_ty, elements, scope, report, errors);
      if let CalcitTypeAnnotation::Tuple(tuple_slots) = env.unfold_type_alias(&expr.ty, ns).as_ref()
        && tuple_slots.len() == resolved_elems.len()
        && resolved_elems.iter().zip(tuple_slots.iter()).all(|(a, s)| env.is_subtype(a, s, ns))
      {
        return Some(expr.ty.clone());
      }
      finish_annotated(
        ctx,
        "list literal",
        &expr.ty,
        Arc::new(CalcitTypeAnnotation::List(elem_ty.clone())),
        errors,
      )
    }

    TypedExprKind::TupleLiteral { elements } => {
      let synth = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(verify_exprs(
        ctx, elements, scope, report, errors,
      )?)));
      finish_annotated(ctx, "tuple literal", &expr.ty, synth, errors)
    }

    TypedExprKind::TupleNth { tuple, index } => {
      let tuple_ty = verify_expr(ctx, tuple, scope, report, errors)?;
      let expanded = env.unfold_type_alias(&tuple_ty, ns);
      let CalcitTypeAnnotation::Tuple(slots) = expanded.as_ref() else {
        ctx.type_err(
          errors,
          format!("tuple projection expects `Tuple`, got `{}`", tuple_ty.to_brief_string()),
        );
        return None;
      };
      let Some(slot_ty) = slots.get(*index) else {
        ctx.type_err(
          errors,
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
      let _ = verify_collection_elements(ctx, "set", elem_ty, elements, scope, report, errors);
      finish_annotated(
        ctx,
        "set literal",
        &expr.ty,
        Arc::new(CalcitTypeAnnotation::Set(elem_ty.clone())),
        errors,
      )
    }

    TypedExprKind::MapLiteral { key_ty, val_ty, entries } => {
      ctx.check_no_dynamic(errors, key_ty, ctx.allow_decode_dyn, "map literal key type");
      ctx.check_no_dynamic(errors, val_ty, ctx.allow_decode_dyn, "map literal value type");
      for (idx, (k, v)) in entries.iter().enumerate() {
        for (expr_item, expected, role) in [(k, key_ty, "key"), (v, val_ty, "value")] {
          if let Some(actual) = verify_expr(ctx, expr_item, scope, report, errors)
            && !contains_dynamic_type(expected)
          {
            ctx.check_subtype_desc(errors, &actual, expected, &format!("map literal entry #{idx} {role}"));
          }
        }
      }
      finish_annotated(
        ctx,
        "map literal",
        &expr.ty,
        Arc::new(CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone())),
        errors,
      )
    }

    TypedExprKind::DynBox { value, trait_def } => {
      let val_ty = verify_expr(ctx, value, scope, report, errors)?;
      if !is_trait_object_safe(trait_def) {
        ctx.trait_err(
          errors,
          format!(
            "`dyn:box` requires an object-safe trait, but `{}` mentions non-receiver `Self` or lacks receiver",
            trait_def.name
          ),
        );
      }
      if !env.type_implements_trait(&val_ty, trait_def, ns, &ctx.type_var_bounds) {
        ctx.trait_err(
          errors,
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
      let eff_ty = if !contains_dynamic_type(&value.ty) && env.is_subtype(&val_ty, &value.ty, ns) {
        &value.ty
      } else {
        &val_ty
      };
      verify_any_type_key_and_hash(ctx, "`any:box`", "operand", eff_ty, type_key, *type_hash, errors);
      if !matches!(expr.ty.as_ref(), CalcitTypeAnnotation::Any) {
        ctx.any_err(
          errors,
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
      ctx.check_no_dynamic(errors, target_ty, false, "`any:downcast` target type");
      let boxed_ty = verify_expr(ctx, boxed, scope, report, errors)?;
      if !env.is_subtype(&boxed_ty, &CalcitTypeAnnotation::Any, ns) {
        ctx.any_err(
          errors,
          format!("`any:downcast` operand must synthesize `Any`, got `{}`", boxed_ty.to_brief_string()),
        );
      }
      verify_any_type_key_and_hash(ctx, "`any:downcast`", "target", target_ty, type_key, *type_hash, errors);
      match extract_core_option_payload(env, &expr.ty, ns) {
        None => ctx.any_err(
          errors,
          format!(
            "`any:downcast` must return `calcit.core/Option<{}>`, got non-Option type `{}`",
            target_ty.to_brief_string(),
            expr.ty.to_brief_string()
          ),
        ),
        Some(inner) if !env.types_equivalent(inner, target_ty, ns) => ctx.any_err(
          errors,
          format!(
            "`any:downcast` Option payload `{}` does not match target type `{}`",
            inner.to_brief_string(),
            target_ty.to_brief_string()
          ),
        ),
        Some(_) => {}
      }
      Some(core_option_type(target_ty.clone()))
    }

    TypedExprKind::Lambda(func) => {
      let lambda_owner = format!("{owner}/<lambda>");
      let lambda_allow_decode = ctx.allow_decode_dyn || (ctx.js_target_mode && fn_has_static_decode_boundary(env, ns, &expr.ty, func));
      let mut lambda_bounds = ctx.type_var_bounds.clone();
      let expr_fn_sig = env.resolve_to_fn(&expr.ty, ns);
      if let Some(sig) = &expr_fn_sig {
        insert_where_bounds(&mut lambda_bounds, &sig.where_bounds);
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
      if let CalcitTypeAnnotation::Fn(synth_sig) = synth.as_ref() {
        let diverge = body_type
          .as_ref()
          .is_some_and(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Never));
        let fwd_arity = proc_forwarder_arity(func);
        let poly_annot = expr_fn_sig.as_ref().filter(|s| !s.generics.is_empty());
        if diverge || fwd_arity.is_some() || poly_annot.is_some() {
          let mut updated = synth_sig.as_ref().clone();
          if diverge {
            updated.return_type = Arc::new(CalcitTypeAnnotation::Never);
          }
          if let Some(arity) = fwd_arity {
            updated.runtime_arity = Some(arity);
          }
          if let Some(annot_sig) = poly_annot {
            updated.generics = annot_sig.generics.clone();
            updated.where_bounds = annot_sig.where_bounds.clone();
            updated.features = annot_sig.features.clone();
          }
          synth = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(updated)));
        }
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
          ctx.check_subtype_desc(errors, &val_ty, inner_ty, "`reset!` value");
        }
        _ => ctx.type_err(
          errors,
          format!("`reset!` target must have type `Ref<T>`, got `{}`", target_ty.to_brief_string()),
        ),
      }
      finish_annotated(ctx, "`reset!`", &expr.ty, val_ty, errors)
    }

    TypedExprKind::JsHostBoundary(op) => {
      if !ctx.js_target_mode {
        ctx.err(
          errors,
          CoreLintErrorKind::JsHostBoundary,
          "`JsHostBoundary` expression belongs to `:js-ffi` and is rejected in portable Static Core",
        );
      }
      op.for_each_child(|child| {
        let _ = verify_expr(ctx, child, scope, report, errors);
      });
      (ctx.js_target_mode && (!contains_dynamic_type(&expr.ty) || ctx.allow_decode_dyn)).then(|| expr.ty.clone())
    }
  }
}

pub(super) fn prefer_annotated_if_subtype(
  ctx: &FnVerifyCtx<'_, '_>,
  annotated: &Arc<CalcitTypeAnnotation>,
  synth: Arc<CalcitTypeAnnotation>,
) -> Arc<CalcitTypeAnnotation> {
  if !contains_dynamic_type(annotated) && ctx.env.is_subtype(&synth, annotated, ctx.ns) {
    annotated.clone()
  } else {
    synth
  }
}

fn verify_any_type_key_and_hash(
  ctx: &FnVerifyCtx<'_, '_>,
  op_name: &str,
  role: &str,
  ty: &Arc<CalcitTypeAnnotation>,
  type_key: &str,
  type_hash: u64,
  errors: &mut Vec<CoreLintError>,
) {
  match ctx.env.canonical_type_key(ty, ctx.ns) {
    Err(err) => ctx.any_err(
      errors,
      format!(
        "{op_name} {role} type `{}` is not closed/monomorphic: {}",
        ty.to_brief_string(),
        err.message
      ),
    ),
    Ok(expected_key) => {
      if type_key.is_empty() {
        ctx.any_err(errors, format!("{op_name} is missing compile-time canonical `type_key`"));
      } else if type_key != expected_key {
        ctx.any_err(
          errors,
          format!("{op_name} type_key `{type_key}` disagrees with {role} canonical key `{expected_key}`"),
        );
      } else if canonical_type_hash(type_key) != type_hash {
        ctx.any_err(
          errors,
          format!(
            "{op_name} type_hash {type_hash:#x} disagrees with FNV-1a hash of `{type_key}` ({:#x})",
            canonical_type_hash(type_key)
          ),
        );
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
      ctx.dyn_err(
        errors,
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
    ctx.type_err(
      errors,
      format!(
        "{site} is annotated as `Never`, but bottom-up synthesis yields `{}`",
        synthesized.to_brief_string()
      ),
    );
    return;
  }
  if ctx.env.is_subtype(synthesized, annotated, ctx.ns)
    || (allow_partial_never_join && has_never_type_arg(annotated) && ctx.env.is_subtype(annotated, synthesized, ctx.ns))
  {
    return;
  }
  ctx.type_err(
    errors,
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
  if !ctx.check_arity(
    errors,
    "`recur`",
    arg_tys.len(),
    fixed,
    target_fn.rest_param.is_none().then_some(fixed),
  ) {
    return;
  }
  for (idx, (maybe_arg, param)) in arg_tys[..fixed].iter().zip(target_fn.params.iter()).enumerate() {
    if let Some(arg_ty) = maybe_arg
      && !contains_dynamic_type(&param.ty)
    {
      ctx.check_subtype_desc(errors, arg_ty, &param.ty, &format!("`recur` argument #{idx} (`{}`)", param.sym));
    }
  }
  let Some(rest_param) = &target_fn.rest_param else { return };
  if arg_tys.len() == fixed + 1
    && let Some(single_rest) = &arg_tys[fixed]
    && ctx.env.is_subtype(single_rest, &rest_param.ty, ctx.ns)
  {
    return;
  }
  let rest_elem = match rest_param.ty.as_ref() {
    CalcitTypeAnnotation::List(inner) => inner.as_ref(),
    other => other,
  };
  for (offset, maybe_extra) in arg_tys[fixed..].iter().enumerate() {
    if let Some(extra_ty) = maybe_extra
      && !contains_dynamic_type(rest_elem)
    {
      ctx.check_subtype_desc(
        errors,
        extra_ty,
        rest_elem,
        &format!("`recur` variadic argument #{}", fixed + offset),
      );
    }
  }
}
