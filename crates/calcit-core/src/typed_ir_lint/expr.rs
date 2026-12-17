//! Bottom-up expression synthesis, type preservation, annotation checking,
//! and tail-recursion (`recur`) verification.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{CORE_NS, CalcitGenericBound, CalcitTypeAnnotation as Ty, canonical_type_hash};
use crate::typed_ir::{TypedExpr, TypedExprKind as Kind, TypedFn, TypedJsHostOp, TypedLiteral, TypedTypeValue};

use super::calls::{CallLintArgs, lookup_global_value_type, proc_forwarder_arity, verify_direct_call};
use super::defs::{FnVerifyCtx, LocalScope, insert_where_bounds, verify_typed_fn};
use super::env::{CoreLintEnv, def_owner_ns};
use super::generics::{bind_generic_vars, check_where_bounds};
use super::match_check::verify_match_expr;
use super::methods::{check_fn_signature_call, lookup_trait_method_type, verify_method_call, verify_specialized_trait_method_call};
use super::narrowing::{bind_fresh_local, eval_static_type_predicate, join_branches_with_decode_fallback, narrow_scopes_for_if};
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
) -> Option<Vec<Arc<Ty>>> {
  exprs.iter().map(|e| verify_expr(ctx, e, scope, report, errors)).collect()
}

pub(super) fn verify_seq(
  ctx: &FnVerifyCtx<'_, '_>,
  exprs: &[TypedExpr],
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  if exprs.is_empty() {
    return Some(Arc::new(Ty::Unit));
  }
  exprs.iter().fold(None, |_, item| verify_expr(ctx, item, scope, report, errors))
}

fn finish_exact(
  ctx: &FnVerifyCtx<'_, '_>,
  site: &str,
  annotated: &Arc<Ty>,
  synth: Arc<Ty>,
  allow_partial: bool,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  check_node_annotation(ctx, site, annotated, &synth, allow_partial, errors);
  Some(synth)
}

pub(super) fn finish_annotated(
  ctx: &FnVerifyCtx<'_, '_>,
  site: &str,
  annotated: &Arc<Ty>,
  synth: Arc<Ty>,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  check_node_annotation(ctx, site, annotated, &synth, true, errors);
  Some(
    if !contains_dynamic_type(annotated) && ctx.env.is_subtype(&synth, annotated, ctx.ns) {
      annotated.clone()
    } else {
      synth
    },
  )
}

fn resolve_struct_field_ty(
  ctx: &FnVerifyCtx<'_, '_>,
  sd: &crate::calcit::CalcitStructDef,
  bindings: &HashMap<Arc<str>, Arc<Ty>>,
  field: &EdnTag,
  field_index: Option<usize>,
  missing_prefix: &str,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  let Some(idx) = sd.index_of(field.ref_str()) else {
    ctx.struct_err(errors, format!("{missing_prefix} `{field}` does not exist on struct `{}`", sd.name));
    return None;
  };
  check_recorded_index(
    ctx,
    CoreLintErrorKind::InvalidStructOp,
    &format!("struct `{}` field `{field}`", sd.name),
    idx,
    field_index,
    errors,
  );
  Some(qualify_and_subst(
    ctx.env,
    def_owner_ns(sd.definition_ref.as_deref()),
    sd.field_types.get(idx)?,
    bindings,
  ))
}

/// Shared generic binding, subtype verification, `where`-bound checking, and instantiation for nominal `Struct` / `Enum` constructors.
#[allow(clippy::too_many_arguments)]
fn check_nominal_constructor_args(
  ctx: &FnVerifyCtx<'_, '_>,
  err_kind: CoreLintErrorKind,
  label: &str,
  owner_ns: &str,
  generics: &[Arc<str>],
  where_bounds: &[CalcitGenericBound],
  items: &[(&Arc<Ty>, &Arc<Ty>, String)],
  seed_bindings: Option<&[Arc<Ty>]>,
  allow_js_dyn_field: bool,
  errors: &mut Vec<CoreLintError>,
) -> Vec<Arc<Ty>> {
  let mut bindings = HashMap::new();
  for (tmpl, actual, _) in items {
    bind_generic_vars(
      ctx.env,
      &ctx.env.qualify_type_refs_in_ns(tmpl, owner_ns),
      actual,
      generics,
      &mut bindings,
      ctx.ns,
    );
  }
  if let Some(seed) = seed_bindings {
    for (g, a) in generics.iter().zip(seed) {
      bindings.entry(g.clone()).or_insert_with(|| a.clone());
    }
  }
  for (tmpl, actual, item_desc) in items {
    let exp = qualify_and_subst(ctx.env, owner_ns, tmpl, &bindings);
    if !(allow_js_dyn_field && ctx.js_target_mode && matches!(exp.as_ref(), Ty::Dynamic)) && !ctx.env.is_subtype(actual, &exp, ctx.ns) {
      ctx.expect_ty(errors, err_kind, item_desc, actual, &exp);
    }
  }
  check_where_bounds(ctx, where_bounds, &bindings, label, errors);
  generics
    .iter()
    .map(|g| bindings.get(g).cloned().unwrap_or_else(|| Arc::new(Ty::Never)))
    .collect()
}

#[allow(clippy::too_many_arguments)]
fn verify_collection_elements(
  ctx: &FnVerifyCtx<'_, '_>,
  kind: &str,
  elem_ty: &Arc<Ty>,
  elements: &[TypedExpr],
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Vec<Arc<Ty>> {
  ctx.check_no_dynamic(errors, elem_ty, ctx.allow_decode_dyn, &format!("{kind} literal `elem_ty`"));
  elements
    .iter()
    .enumerate()
    .filter_map(|(idx, el)| {
      let el_ty = verify_expr(ctx, el, scope, report, errors)?;
      if !contains_dynamic_type(elem_ty) {
        ctx.check_subtype_desc(errors, &el_ty, elem_ty, &format!("{kind} literal element #{idx}"));
      }
      Some(el_ty)
    })
    .collect()
}

pub(super) fn verify_expr_in_case(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  if let Kind::If {
    cond,
    then_branch,
    else_branch,
  } = &expr.kind
    && let Some(decided) = eval_static_type_predicate(ctx, cond, scope)
  {
    let (then_sc, else_sc) = narrow_scopes_for_if(ctx, cond, scope);
    return verify_expr_in_case(
      ctx,
      if decided { then_branch } else { else_branch },
      if decided { &then_sc } else { &else_sc },
      report,
      errors,
    );
  }
  verify_expr(ctx, expr, scope, report, errors)
}

fn ret_or_never(args: &[Arc<Ty>], ret: Arc<Ty>) -> Arc<Ty> {
  if args.iter().any(|ty| matches!(ty.as_ref(), Ty::Never)) {
    Arc::new(Ty::Never)
  } else {
    ret
  }
}

pub(super) fn qualify_and_subst(
  env: &CoreLintEnv<'_>,
  owner_ns: &str,
  raw_ty: &Arc<Ty>,
  bindings: &HashMap<Arc<str>, Arc<Ty>>,
) -> Arc<Ty> {
  let q = env.qualify_type_refs_in_ns(raw_ty, owner_ns);
  if bindings.is_empty() { q } else { q.substitute_type_vars(bindings) }
}

pub(super) fn check_recorded_index(
  ctx: &FnVerifyCtx<'_, '_>,
  kind: CoreLintErrorKind,
  subject: &str,
  expected: usize,
  actual: Option<usize>,
  errors: &mut Vec<CoreLintError>,
) {
  if let Some(a) = actual
    && a != expected
  {
    ctx.err(errors, kind, format!("{subject} has index {expected}, but IR recorded {a}"));
  }
}

pub(super) fn verify_expr(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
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

fn verify_expr_inner(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  scope: &LocalScope,
  report: &mut CoreLintReport,
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<Ty>> {
  report.expressions_checked += 1;
  let (env, ns, owner) = (ctx.env, ctx.ns, ctx.owner);
  ctx.check_no_dynamic(errors, &expr.ty, ctx.allow_decode_dyn, "expression");

  match &expr.kind {
    Kind::Opaque(raw) => {
      ctx.err(
        errors,
        CoreLintErrorKind::OpaqueNode,
        format!("unlowered `Opaque` form in Typed Core IR: {raw}"),
      );
      None
    }

    Kind::Literal(lit) => {
      let synth = match lit {
        TypedLiteral::Unit => Arc::new(Ty::Unit),
        TypedLiteral::Nil => Arc::new(Ty::Nil),
        TypedLiteral::Bool(_) => Arc::new(Ty::Bool),
        TypedLiteral::Number(n) => match expr.ty.as_ref() {
          Ty::Numeric(r) if r.accepts(*n) => expr.ty.clone(),
          _ => Arc::new(Ty::Number),
        },
        TypedLiteral::Str(_) => Arc::new(Ty::String),
        TypedLiteral::Tag(_) => Arc::new(Ty::Tag),
        TypedLiteral::Buffer(_) => Arc::new(Ty::Buffer),
      };
      finish_exact(ctx, "literal", &expr.ty, synth, false, errors)
    }

    Kind::Local { sym, idx } => {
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

    Kind::GlobalRef {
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
      finish_exact(ctx, &format!("global `{ref_ns}/{ref_def}`"), &expr.ty, global_ty, false, errors)
    }

    Kind::TypeValue(tv) => {
      let synth = Arc::new(match tv {
        TypedTypeValue::StructDef(s) => Ty::StructDef(s.clone()),
        TypedTypeValue::EnumDef(e) => Ty::EnumDef(e.clone()),
        TypedTypeValue::Trait(t) => Ty::trait_bound(t.clone()),
        TypedTypeValue::Impl(i) => Ty::ImplDef(i.clone()),
      });
      finish_exact(ctx, "type value", &expr.ty, synth, false, errors)
    }

    Kind::Let { binding, init, body } => {
      ctx.check_no_dynamic(
        errors,
        &binding.ty,
        ctx.allow_decode_dyn,
        &format!("`let` binding `{}`", binding.sym),
      );
      let init_ty = verify_expr(ctx, init, scope, report, errors);
      let unannot_decode = ctx.allow_decode_dyn && matches!(binding.ty.as_ref(), Ty::Never);
      if let Some(actual) = &init_ty
        && !contains_dynamic_type(&binding.ty)
        && !unannot_decode
      {
        ctx.check_subtype_desc(errors, actual, &binding.ty, &format!("`let` binding `{}` initializer", binding.sym));
      }
      let mut inner_scope = scope.clone();
      let refine = init_ty
        .as_ref()
        .and_then(|t| env.resolve_to_fn(t, ns))
        .is_some_and(|s| matches!(s.return_type.as_ref(), Ty::Never))
        || matches!(binding.ty.as_ref(), Ty::OpenFamily(f) if f.is_def_meta());
      let scope_ty = match &init_ty {
        Some(a) if unannot_decode || (refine && !contains_dynamic_type(a) && env.is_subtype(a, &binding.ty, ns)) => a.clone(),
        _ => binding.ty.clone(),
      };
      bind_fresh_local(&mut inner_scope, &binding.sym, binding.idx, scope_ty);
      let body_ty = verify_seq(ctx, body, &inner_scope, report, errors)?;
      finish_exact(ctx, "`let` expression", &expr.ty, body_ty, true, errors)
    }

    Kind::Do(items) => {
      let synth = verify_seq(ctx, items, scope, report, errors)?;
      finish_exact(
        ctx,
        if items.is_empty() { "empty `do`" } else { "`do` block" },
        &expr.ty,
        synth,
        !items.is_empty(),
        errors,
      )
    }

    Kind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      if let Some(cond_ty) = verify_expr(ctx, cond, scope, report, errors) {
        ctx.check_subtype_desc(errors, &cond_ty, &Ty::Bool, "`if` condition");
      }
      let (then_sc, else_sc) = narrow_scopes_for_if(ctx, cond, scope);
      let (Some(t1), Some(t2)) = (
        verify_expr(ctx, then_branch, &then_sc, report, errors),
        verify_expr(ctx, else_branch, &else_sc, report, errors),
      ) else {
        return None;
      };
      let Some(joined) = join_branches_with_decode_fallback(ctx, &expr.ty, &t1, &t2) else {
        let (b1, b2) = (t1.to_brief_string(), t2.to_brief_string());
        ctx.type_err(errors, format!("incompatible `if` branch types: then `{b1}`, else `{b2}`"));
        return None;
      };
      finish_annotated(ctx, "`if` expression", &expr.ty, joined, errors)
    }

    Kind::Recur(args) => {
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
      if !matches!(expr.ty.as_ref(), Ty::Never) {
        ctx.expect_err(errors, CoreLintErrorKind::InvalidRecur, "`recur` node", &expr.ty, "`Never`");
      }
      Some(Arc::new(Ty::Never))
    }

    Kind::CallDirect {
      callee_ns,
      callee_def,
      args,
    } => {
      let inline_try = callee_ns.as_ref() == CORE_NS && callee_def.as_ref() == "&try-catch";
      let checked_js = ctx.js_target_mode
        && callee_ns.as_ref() == CORE_NS
        && matches!(callee_def.as_ref(), "decode-map-as" | "try-decode-map-as")
        && !contains_dynamic_type(&expr.ty);
      let arg_tys = args
        .iter()
        .enumerate()
        .map(|(idx, arg)| {
          if inline_try
            && idx == 0
            && let Kind::Lambda(b) = &arg.kind
            && b.params.is_empty()
            && b.rest_param.is_none()
            && let [inner] = b.body.as_slice()
          {
            report.expressions_checked += 1;
            let actual = verify_expr(ctx, inner, scope, report, errors)?;
            check_node_annotation(ctx, "inlined try body", &b.return_ty, &actual, true, errors);
            return finish_exact(ctx, "inlined try thunk", &arg.ty, fn_type_from_typed_fn(b), false, errors);
          }
          if checked_js
            && idx == 0
            && let Kind::JsHostBoundary(op @ (TypedJsHostOp::ToCalcitData { .. } | TypedJsHostOp::ExtractCirruEdn { .. })) = &arg.kind
          {
            report.expressions_checked += 1;
            let mut valid = true;
            op.for_each_child(|c| valid &= verify_expr(ctx, c, scope, report, errors).is_some());
            return valid.then(|| Arc::new(Ty::Dynamic));
          }
          verify_expr(ctx, arg, scope, report, errors)
        })
        .collect::<Option<Vec<_>>>()?;
      let label = format!("direct call `{callee_ns}/{callee_def}`");
      let ret = verify_direct_call(
        ctx,
        callee_ns,
        callee_def,
        CallLintArgs::new(Some(args), &arg_tys, scope),
        &expr.ty,
        &label,
        errors,
      )?;
      finish_exact(ctx, &label, &expr.ty, ret, true, errors)
    }

    Kind::CallProc { proc, args } => {
      let resolved = verify_exprs(ctx, args, scope, report, errors)?;
      let label = format!("proc call `{}`", proc.as_ref());
      let ret = verify_proc_call(
        ctx,
        *proc,
        CallLintArgs::new(Some(args), &resolved, scope),
        &expr.ty,
        &label,
        errors,
      )?;
      finish_exact(ctx, &label, &expr.ty, ret_or_never(&resolved, ret), true, errors)
    }

    Kind::CallDynamic { callee, args } => {
      let callee_ty = verify_expr(ctx, callee, scope, report, errors)?;
      let resolved = verify_exprs(ctx, args, scope, report, errors)?;
      let unfolded = env.unfold_type_alias(&callee_ty, ns);
      let is_open_fn = matches!(unfolded.as_ref(), Ty::DynFn)
        && matches!(&callee.kind, Kind::Local { sym, idx } if scope.contains_key(&(Arc::from(format!("#narrowed_open_fn:{sym}")), *idx)));
      if ctx.allow_decode_dyn
        && (matches!(unfolded.as_ref(), Ty::Dynamic) || (ctx.js_target_mode && matches!(unfolded.as_ref(), Ty::JsObject)) || is_open_fn)
      {
        return Some(ret_or_never(&resolved, Arc::new(Ty::Dynamic)));
      }
      let Some(fn_sig) = env.resolve_to_fn(&callee_ty, ns) else {
        let is_js = matches!(unfolded.as_ref(), Ty::JsObject)
          || env
            .resolve_struct(unfolded.as_ref(), ns)
            .is_some_and(|(s, _)| s.definition_ref.as_deref() == Some("calcit.core/JsCallable"));
        let hint = if is_js {
          " (narrow JS host functions with `js-cast` / `try-js-cast` to a closed `Fn` signature inside a `:features :js-ffi` adapter, or declare a `defexternal` host trait / `:ffi :js` binding)"
        } else {
          ""
        };
        let b = callee_ty.to_brief_string();
        ctx.type_err(errors, format!("dynamic call target must have a closed `Fn` type, got `{b}`{hint}"));
        return None;
      };
      let ret = check_fn_signature_call(ctx, &fn_sig, None, false, &resolved, &expr.ty, "higher-order function call", errors)?;
      finish_exact(
        ctx,
        "higher-order function call",
        &expr.ty,
        ret_or_never(&resolved, ret),
        true,
        errors,
      )
    }

    Kind::CallMethod { receiver, method, args } => {
      let recv_ty = verify_expr(ctx, receiver, scope, report, errors)?;
      let resolved = verify_exprs(ctx, args, scope, report, errors)?;
      let ret = verify_method_call(ctx, &recv_ty, method.as_ref(), &resolved, &expr.ty, errors)?;
      finish_exact(ctx, &format!("method call `.{method}`"), &expr.ty, ret, true, errors)
    }

    Kind::TraitCall {
      trait_def,
      trait_ref,
      method,
      receiver,
      args,
    } => {
      let trait_ref_ty = verify_expr(ctx, trait_ref, scope, report, errors);
      let recv_ty = verify_expr(ctx, receiver, scope, report, errors)?;
      let resolved = verify_exprs(ctx, args, scope, report, errors)?;
      let Some(target) = trait_def
        .clone()
        .or_else(|| trait_ref_ty.as_ref().and_then(|t| env.resolve_trait(t, ns)))
      else {
        ctx.trait_err(
          errors,
          format!("`&trait-call` for `:{method}` could not resolve target trait definition"),
        );
        return None;
      };
      if !env.type_implements_trait(&recv_ty, &target, ns, &ctx.type_var_bounds) {
        let rb = recv_ty.to_brief_string();
        ctx.trait_err(
          errors,
          format!(
            "receiver `{rb}` does not implement trait `{}` in `&trait-call :{method}`",
            target.name
          ),
        );
      }
      let Some(m_ty) = lookup_trait_method_type(&target, method.ref_str()) else {
        ctx.trait_err(errors, format!("method `:{method}` does not exist on trait `{}`", target.name));
        return None;
      };
      let Some(sig) = env.resolve_to_fn(&m_ty, ns) else {
        ctx.trait_err(
          errors,
          format!("trait `{}` member `:{method}` has no callable `Fn` signature", target.name),
        );
        return None;
      };
      let label = format!("trait call `{}/{}`", target.name, method);
      let ret = verify_specialized_trait_method_call(ctx, &sig, &recv_ty, &resolved, &expr.ty, true, false, &label, errors)?;
      finish_exact(ctx, &label, &expr.ty, ret, true, errors)
    }

    Kind::StructConstruct { struct_def, fields } => {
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
      let (mut seen, mut check_items) = (HashSet::<EdnTag>::new(), Vec::new());
      for (tag, maybe_ty) in &field_tys {
        if !seen.insert((*tag).clone()) {
          ctx.struct_err(errors, format!("duplicate field `{tag}` in `{}` struct construction", def.name));
        } else if let Some(fidx) = def.index_of(tag.ref_str()) {
          if let (Some(tmpl), Some(val_ty)) = (def.field_types.get(fidx), maybe_ty) {
            check_items.push((tmpl, val_ty, format!("struct `{}` field `{tag}`", def.name)));
          }
        } else {
          ctx.struct_err(errors, format!("unknown field `{tag}` in struct `{}`", def.name));
        }
      }
      for (idx, req) in def.fields.iter().enumerate() {
        if !seen.contains(req) && def.field_default(idx).is_none() {
          ctx.struct_err(errors, format!("missing required field `{req}` in struct `{}`", def.name));
        }
      }
      let seed = (!def.generics.is_empty())
        .then(|| env.resolve_struct(&expr.ty, ns))
        .flatten()
        .filter(|(s, a)| same_struct_identity(def, s) && a.len() == def.generics.len())
        .map(|(_, a)| a);
      let type_args = check_nominal_constructor_args(
        ctx,
        CoreLintErrorKind::InvalidStructOp,
        &format!("struct `{}`", def.name),
        def_owner_ns(def.definition_ref.as_deref()),
        &def.generics,
        &def.where_bounds,
        &check_items,
        seed.as_deref(),
        true,
        errors,
      );
      finish_exact(
        ctx,
        &format!("struct `{}` construct", def.name),
        &expr.ty,
        Arc::new(Ty::Struct(def.clone(), Arc::new(type_args))),
        true,
        errors,
      )
    }

    Kind::StructFieldGet {
      target,
      field,
      field_index,
    } => {
      let target_ty = verify_expr(ctx, target, scope, report, errors)?;
      let Some((sd, t_args)) = env.resolve_struct(&target_ty, ns) else {
        ctx.expect_err(
          errors,
          CoreLintErrorKind::InvalidStructOp,
          &format!("struct field access `{field}`"),
          &target_ty,
          "nominal struct",
        );
        return None;
      };
      let bindings: HashMap<_, _> = sd.generics.iter().cloned().zip(t_args).collect();
      let synth = resolve_struct_field_ty(ctx, &sd, &bindings, field, *field_index, "field", errors)?;
      finish_exact(ctx, &format!("struct field `{}.{field}`", sd.name), &expr.ty, synth, false, errors)
    }

    Kind::StructFieldUpdate { target, updates } => {
      let target_ty = verify_expr(ctx, target, scope, report, errors)?;
      if ctx.allow_decode_dyn && env.unfold_type_alias(&target_ty, ns).is_any_struct_family() {
        updates.iter().for_each(|u| {
          let _ = verify_expr(ctx, &u.value, scope, report, errors);
        });
        return Some(target_ty);
      }
      let Some((sd, t_args)) = env.resolve_struct(&target_ty, ns) else {
        ctx.expect_err(
          errors,
          CoreLintErrorKind::InvalidStructOp,
          "struct field update",
          &target_ty,
          "nominal struct",
        );
        return None;
      };
      let bindings: HashMap<_, _> = sd.generics.iter().cloned().zip(t_args).collect();
      for upd in updates {
        let val_ty = verify_expr(ctx, &upd.value, scope, report, errors);
        let Some(exp_ty) = resolve_struct_field_ty(ctx, &sd, &bindings, &upd.field, upd.field_index, "updated field", errors) else {
          continue;
        };
        if let Some(actual) = val_ty
          && !(ctx.js_target_mode && matches!(exp_ty.as_ref(), Ty::Dynamic))
          && !env.is_subtype(&actual, &exp_ty, ns)
        {
          ctx.expect_ty(
            errors,
            CoreLintErrorKind::InvalidStructOp,
            &format!("struct `{}` field `{}` update", sd.name, upd.field),
            &actual,
            &exp_ty,
          );
        }
      }
      finish_exact(
        ctx,
        &format!("struct `{}` field update", sd.name),
        &expr.ty,
        target_ty,
        true,
        errors,
      )
    }

    Kind::EnumConstruct {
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
      if Ty::is_anonymous_enum_def(def) {
        let resolved: Vec<_> = payload_tys.into_iter().collect::<Option<Vec<_>>>()?;
        for (idx, pt) in resolved.iter().enumerate() {
          ctx.check_no_dynamic(
            errors,
            pt,
            ctx.allow_decode_dyn,
            &format!("anonymous enum `:{variant}` payload #{idx}"),
          );
        }
        let adhoc = env.resolve_enum(&expr.ty, ns).is_some_and(|(e, _)| Ty::is_anonymous_enum_def(&e));
        return Some(if adhoc && !contains_dynamic_type(&expr.ty) {
          expr.ty.clone()
        } else {
          Arc::new(Ty::enum_type(def.clone()))
        });
      }
      let Some(exp_idx) = def.variants().iter().position(|v| v.tag == *variant) else {
        ctx.enum_err(errors, format!("variant `:{variant}` does not exist on enum `{}`", def.name()));
        return None;
      };
      check_recorded_index(
        ctx,
        CoreLintErrorKind::InvalidEnumOp,
        &format!("enum `{}` variant `:{variant}`", def.name()),
        exp_idx,
        *variant_index,
        errors,
      );
      let var_def = &def.variants()[exp_idx];
      if payloads.len() != var_def.arity() {
        let (en, va, pl) = (def.name(), var_def.arity(), payloads.len());
        ctx.enum_err(
          errors,
          format!("enum `{en}` variant `:{variant}` expects {va} payload(s), got {pl}"),
        );
        return None;
      }
      let resolved: Vec<_> = payload_tys.into_iter().collect::<Option<Vec<_>>>()?;
      let check_items: Vec<_> = var_def
        .payload_types()
        .iter()
        .zip(&resolved)
        .enumerate()
        .map(|(idx, (t, a))| (t, a, format!("enum `{}` variant `:{variant}` payload #{idx}", def.name())))
        .collect();
      let type_args = check_nominal_constructor_args(
        ctx,
        CoreLintErrorKind::InvalidEnumOp,
        &format!("enum `{}`", def.name()),
        def_owner_ns(def.definition_ref().map(AsRef::as_ref)),
        def.generics(),
        def.where_bounds(),
        &check_items,
        None,
        false,
        errors,
      );
      finish_annotated(
        ctx,
        &format!("enum `{}` `:{variant}` construct", def.name()),
        &expr.ty,
        Arc::new(Ty::Enum(def.clone(), Arc::new(type_args))),
        errors,
      )
    }

    Kind::Match { scrutinee, enum_def, arms } => {
      verify_match_expr(ctx, expr, scrutinee, enum_def.as_ref(), arms, scope, report, errors)
    }

    Kind::ListLiteral { elem_ty, elements } => {
      let resolved = verify_collection_elements(ctx, "list", elem_ty, elements, scope, report, errors);
      if let Ty::Tuple(slots) = env.unfold_type_alias(&expr.ty, ns).as_ref()
        && slots.len() == resolved.len()
        && resolved.iter().zip(slots.iter()).all(|(a, s)| env.is_subtype(a, s, ns))
      {
        return Some(expr.ty.clone());
      }
      finish_annotated(ctx, "list literal", &expr.ty, Arc::new(Ty::List(elem_ty.clone())), errors)
    }

    Kind::TupleLiteral { elements } => {
      let synth = Arc::new(Ty::Tuple(Arc::new(verify_exprs(ctx, elements, scope, report, errors)?)));
      finish_annotated(ctx, "tuple literal", &expr.ty, synth, errors)
    }

    Kind::TupleNth { tuple, index } => {
      let tuple_ty = verify_expr(ctx, tuple, scope, report, errors)?;
      let expanded = env.unfold_type_alias(&tuple_ty, ns);
      let Ty::Tuple(slots) = expanded.as_ref() else {
        ctx.expect_type(errors, "tuple projection", &tuple_ty, "`Tuple`");
        return None;
      };
      let Some(slot_ty) = slots.get(*index) else {
        ctx.type_err(
          errors,
          format!("tuple projection index {index} out of bounds for len {}", slots.len()),
        );
        return None;
      };
      finish_exact(ctx, "tuple projection", &expr.ty, slot_ty.clone(), true, errors)
    }

    Kind::SetLiteral { elem_ty, elements } => {
      let _ = verify_collection_elements(ctx, "set", elem_ty, elements, scope, report, errors);
      finish_annotated(ctx, "set literal", &expr.ty, Arc::new(Ty::Set(elem_ty.clone())), errors)
    }

    Kind::MapLiteral { key_ty, val_ty, entries } => {
      ctx.check_no_dynamic(errors, key_ty, ctx.allow_decode_dyn, "map literal key type");
      ctx.check_no_dynamic(errors, val_ty, ctx.allow_decode_dyn, "map literal value type");
      for (idx, (k, v)) in entries.iter().enumerate() {
        for (item, expected, role) in [(k, key_ty, "key"), (v, val_ty, "value")] {
          if let Some(actual) = verify_expr(ctx, item, scope, report, errors)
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
        Arc::new(Ty::Map(key_ty.clone(), val_ty.clone())),
        errors,
      )
    }

    Kind::DynBox { value, trait_def } => {
      let val_ty = verify_expr(ctx, value, scope, report, errors)?;
      if !is_trait_object_safe(trait_def) {
        ctx.trait_err(
          errors,
          format!("`dyn:box` requires object-safe trait, `{}` is not object-safe", trait_def.name),
        );
      }
      if !env.type_implements_trait(&val_ty, trait_def, ns, &ctx.type_var_bounds) {
        let vb = val_ty.to_brief_string();
        ctx.trait_err(
          errors,
          format!("`dyn:box` value `{vb}` does not implement trait `{}`", trait_def.name),
        );
      }
      finish_exact(ctx, "`dyn:box`", &expr.ty, Arc::new(Ty::DynTrait(trait_def.clone())), false, errors)
    }

    Kind::AnyBox {
      value,
      type_key,
      type_hash,
    } => {
      let val_ty = verify_expr(ctx, value, scope, report, errors)?;
      let eff = if !contains_dynamic_type(&value.ty) && env.is_subtype(&val_ty, &value.ty, ns) {
        &value.ty
      } else {
        &val_ty
      };
      verify_any_type_key_and_hash(ctx, "`any:box`", "operand", eff, type_key, *type_hash, errors);
      if !matches!(expr.ty.as_ref(), Ty::Any) {
        ctx.expect_err(errors, CoreLintErrorKind::InvalidAnyOp, "`any:box`", &expr.ty, "`Any`");
      }
      Some(Arc::new(Ty::Any))
    }

    Kind::AnyDowncast {
      boxed,
      target_ty,
      type_key,
      type_hash,
    } => {
      ctx.check_no_dynamic(errors, target_ty, false, "`any:downcast` target type");
      let boxed_ty = verify_expr(ctx, boxed, scope, report, errors)?;
      if !env.is_subtype(&boxed_ty, &Ty::Any, ns) {
        ctx.expect_err(
          errors,
          CoreLintErrorKind::InvalidAnyOp,
          "`any:downcast` operand",
          &boxed_ty,
          "`Any`",
        );
      }
      verify_any_type_key_and_hash(ctx, "`any:downcast`", "target", target_ty, type_key, *type_hash, errors);
      match extract_core_option_payload(env, &expr.ty, ns) {
        None => ctx.expect_err(
          errors,
          CoreLintErrorKind::InvalidAnyOp,
          "`any:downcast` (non-Option)",
          &expr.ty,
          &format!("`calcit.core/Option<{}>`", target_ty.to_brief_string()),
        ),
        Some(inner) if !env.types_equivalent(inner, target_ty, ns) => ctx.expect_ty(
          errors,
          CoreLintErrorKind::InvalidAnyOp,
          "`any:downcast` Option payload",
          inner,
          target_ty,
        ),
        Some(_) => {}
      }
      Some(core_option_type(target_ty.clone()))
    }

    Kind::Lambda(func) => {
      let lambda_owner = format!("{owner}/<lambda>");
      let allow_decode = ctx.allow_decode_dyn || (ctx.js_target_mode && fn_has_static_decode_boundary(env, ns, &expr.ty, func));
      let mut lambda_bounds = ctx.type_var_bounds.clone();
      let expr_fn_sig = env.resolve_to_fn(&expr.ty, ns);
      if let Some(sig) = &expr_fn_sig {
        insert_where_bounds(&mut lambda_bounds, &sig.where_bounds);
      }
      let lctx = FnVerifyCtx {
        owner: &lambda_owner,
        type_var_bounds: lambda_bounds,
        allow_decode_dyn: allow_decode,
        ..*ctx
      };
      let body_type = verify_typed_fn(&lctx, func, scope, ctx.allow_decode_dyn, report, errors);
      let mut synth = fn_type_from_typed_fn(func);
      if let Ty::Fn(synth_sig) = synth.as_ref() {
        let diverge = body_type.as_ref().is_some_and(|t| matches!(t.as_ref(), Ty::Never));
        let fwd_arity = proc_forwarder_arity(func);
        let poly = expr_fn_sig.as_ref().filter(|s| !s.generics.is_empty());
        if diverge || fwd_arity.is_some() || poly.is_some() {
          let mut upd = synth_sig.as_ref().clone();
          if diverge {
            upd.return_type = Arc::new(Ty::Never);
          }
          if let Some(a) = fwd_arity {
            upd.runtime_arity = Some(a);
          }
          if let Some(s) = poly {
            upd.generics = s.generics.clone();
            upd.where_bounds = s.where_bounds.clone();
            upd.features = s.features.clone();
          }
          synth = Arc::new(Ty::Fn(Arc::new(upd)));
        }
      }
      if !allow_decode {
        check_node_annotation(ctx, "lambda", &expr.ty, &synth, false, errors);
      }
      Some(synth)
    }

    Kind::ResetRef { target, value } => {
      let (target_ty, val_ty) = (
        verify_expr(ctx, target, scope, report, errors)?,
        verify_expr(ctx, value, scope, report, errors)?,
      );
      let u_target = env.unfold_type_alias(&target_ty, ns);
      if matches!(u_target.as_ref(), Ty::Never) || matches!(env.unfold_type_alias(&val_ty, ns).as_ref(), Ty::Never) {
        return finish_exact(ctx, "`reset!`", &expr.ty, Arc::new(Ty::Never), true, errors);
      }
      match u_target.as_ref() {
        Ty::Ref(inner, _) => {
          ctx.check_subtype_desc(errors, &val_ty, inner, "`reset!` value");
        }
        _ => ctx.expect_type(errors, "`reset!` target", &target_ty, "`Ref<T>`"),
      }
      finish_annotated(ctx, "`reset!`", &expr.ty, val_ty, errors)
    }

    Kind::JsHostBoundary(op) => {
      if !ctx.js_target_mode {
        ctx.err(
          errors,
          CoreLintErrorKind::JsHostBoundary,
          "`JsHostBoundary` expression belongs to `:js-ffi` and is rejected in portable Static Core",
        );
      }
      op.for_each_child(|c| {
        let _ = verify_expr(ctx, c, scope, report, errors);
      });
      (ctx.js_target_mode && (!contains_dynamic_type(&expr.ty) || ctx.allow_decode_dyn)).then(|| expr.ty.clone())
    }
  }
}

fn verify_any_type_key_and_hash(
  ctx: &FnVerifyCtx<'_, '_>,
  op: &str,
  role: &str,
  ty: &Arc<Ty>,
  type_key: &str,
  type_hash: u64,
  errors: &mut Vec<CoreLintError>,
) {
  match ctx.env.canonical_type_key(ty, ctx.ns) {
    Err(err) => ctx.any_err(
      errors,
      format!(
        "{op} {role} type `{}` is not closed/monomorphic: {}",
        ty.to_brief_string(),
        err.message
      ),
    ),
    Ok(_) if type_key.is_empty() => ctx.any_err(errors, format!("{op} is missing compile-time canonical `type_key`")),
    Ok(exp) if type_key != exp => ctx.any_err(
      errors,
      format!("{op} type_key `{type_key}` disagrees with {role} canonical key `{exp}`"),
    ),
    Ok(_) if canonical_type_hash(type_key) != type_hash => {
      let h = canonical_type_hash(type_key);
      ctx.any_err(
        errors,
        format!("{op} type_hash {type_hash:#x} disagrees with FNV-1a hash of `{type_key}` ({h:#x})"),
      );
    }
    Ok(_) => {}
  }
}

pub(super) fn check_node_annotation(
  ctx: &FnVerifyCtx<'_, '_>,
  site: &str,
  annotated: &Arc<Ty>,
  synthesized: &Arc<Ty>,
  allow_partial_never_join: bool,
  errors: &mut Vec<CoreLintError>,
) {
  if contains_dynamic_type(annotated) {
    return;
  }
  let (sb, ab) = (synthesized.to_brief_string(), annotated.to_brief_string());
  if contains_dynamic_type(synthesized) {
    if !ctx.allow_decode_dyn {
      ctx.dyn_err(
        errors,
        format!("{site} synthesizes unsealed dynamic type `{sb}` despite static annotation `{ab}`"),
      );
    }
    return;
  }
  if matches!(annotated.as_ref(), Ty::Never) && !matches!(synthesized.as_ref(), Ty::Never) {
    ctx.type_err(
      errors,
      format!("{site} is annotated as `Never`, but bottom-up synthesis yields `{sb}`"),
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
    format!("{site} synthesizes `{sb}`, which disagrees with node annotation `{ab}`"),
  );
}

fn check_recur_args(ctx: &FnVerifyCtx<'_, '_>, target_fn: &TypedFn, arg_tys: &[Option<Arc<Ty>>], errors: &mut Vec<CoreLintError>) {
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
  for (idx, (maybe_arg, param)) in arg_tys[..fixed].iter().zip(&target_fn.params).enumerate() {
    if let Some(arg_ty) = maybe_arg
      && !contains_dynamic_type(&param.ty)
    {
      ctx.check_subtype_desc(errors, arg_ty, &param.ty, &format!("`recur` argument #{idx} (`{}`)", param.sym));
    }
  }
  let Some(rest_param) = &target_fn.rest_param else { return };
  if arg_tys.len() == fixed + 1
    && let Some(single) = &arg_tys[fixed]
    && ctx.env.is_subtype(single, &rest_param.ty, ctx.ns)
  {
    return;
  }
  let rest_elem = match rest_param.ty.as_ref() {
    Ty::List(inner) => inner.as_ref(),
    other => other,
  };
  for (offset, maybe_extra) in arg_tys[fixed..].iter().enumerate() {
    if let Some(extra) = maybe_extra
      && !contains_dynamic_type(rest_elem)
    {
      ctx.check_subtype_desc(errors, extra, rest_elem, &format!("`recur` variadic argument #{}", fixed + offset));
    }
  }
}
