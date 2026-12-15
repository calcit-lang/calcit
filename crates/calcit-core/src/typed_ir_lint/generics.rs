//! Polymorphic generic binding, `where`-bound checking, shortcut/nullable proof analysis,
//! enum slot substitution, and `BufList` element inference helpers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CalcitEnumDef, CalcitFnTypeAnnotation, CalcitGenericBound, CalcitProc, CalcitTypeAnnotation};
use crate::typed_ir::{TypedDefKind, TypedExpr, TypedExprKind, TypedLiteral, TypedMatchPattern};

use super::defs::{FnVerifyCtx, LocalScope, push_err};
use super::env::CoreLintEnv;
use super::methods::join_homogeneous_elements;
use super::subtype::{canonical_type_var_name, contains_dynamic_type, is_any_enum_type};
use super::{CoreLintError, CoreLintErrorKind};

pub(super) fn typed_shortcut_tail_is_proven(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  cont_acc_ty: &Arc<CalcitTypeAnnotation>,
  res_ty: &Arc<CalcitTypeAnnotation>,
  subst: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  local_scope: &LocalScope,
) -> bool {
  let subst_ty = |t: &Arc<CalcitTypeAnnotation>| -> Arc<CalcitTypeAnnotation> {
    if subst.is_empty() {
      t.clone()
    } else {
      t.substitute_type_vars(subst)
    }
  };
  let expr_ty = subst_ty(&expr.ty);
  if matches!(expr_ty.as_ref(), CalcitTypeAnnotation::Never) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnum,
      args,
    } if args.len() == 2 => {
      let ctrl_ty = match &args[0].kind {
        TypedExprKind::Local { sym, idx } => local_scope
          .get(&(sym.clone(), *idx))
          .cloned()
          .unwrap_or_else(|| subst_ty(&args[0].ty)),
        _ => subst_ty(&args[0].ty),
      };
      let pay_ty = match &args[1].kind {
        TypedExprKind::Local { sym, idx } => local_scope
          .get(&(sym.clone(), *idx))
          .cloned()
          .unwrap_or_else(|| subst_ty(&args[1].ty)),
        _ => subst_ty(&args[1].ty),
      };
      if contains_dynamic_type(&pay_ty) || !ctx.env.is_subtype(&ctrl_ty, &CalcitTypeAnnotation::Bool, ctx.ns) {
        return false;
      }
      match &args[0].kind {
        TypedExprKind::Literal(TypedLiteral::Bool(true)) => ctx.env.is_subtype(&pay_ty, res_ty, ctx.ns),
        TypedExprKind::Literal(TypedLiteral::Bool(false)) => ctx.env.is_subtype(&pay_ty, cont_acc_ty, ctx.ns),
        _ => ctx.env.is_subtype(&pay_ty, cont_acc_ty, ctx.ns) && ctx.env.is_subtype(&pay_ty, res_ty, ctx.ns),
      }
    }
    TypedExprKind::Do(items) => items
      .last()
      .is_some_and(|tail| typed_shortcut_tail_is_proven(ctx, tail, cont_acc_ty, res_ty, subst, local_scope)),
    TypedExprKind::Let { binding, init, body } => {
      let Some(tail) = body.last() else {
        return false;
      };
      let mut inner_scope = local_scope.clone();
      let bind_ty = subst_ty(&binding.ty);
      let init_ty = subst_ty(&init.ty);
      let refined = if contains_dynamic_type(&bind_ty) && !contains_dynamic_type(&init_ty) {
        init_ty
      } else {
        bind_ty
      };
      inner_scope.insert((binding.sym.clone(), binding.idx), refined);
      typed_shortcut_tail_is_proven(ctx, tail, cont_acc_ty, res_ty, subst, &inner_scope)
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      typed_shortcut_tail_is_proven(ctx, then_branch, cont_acc_ty, res_ty, subst, local_scope)
        && typed_shortcut_tail_is_proven(ctx, else_branch, cont_acc_ty, res_ty, subst, local_scope)
    }
    TypedExprKind::Match { arms, .. } => {
      !arms.is_empty()
        && arms.iter().all(|arm| {
          let mut arm_scope = local_scope.clone();
          if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
            for b in bindings {
              arm_scope.insert((b.sym.clone(), b.idx), subst_ty(&b.ty));
            }
          }
          typed_shortcut_tail_is_proven(ctx, &arm.body, cont_acc_ty, res_ty, subst, &arm_scope)
        })
    }
    _ => false,
  }
}

pub(super) fn join_nullable_aware(
  ctx: &FnVerifyCtx<'_, '_>,
  label: &str,
  tys: &[Arc<CalcitTypeAnnotation>],
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let mut has_nil = false;
  let mut non_nil: Vec<Arc<CalcitTypeAnnotation>> = Vec::with_capacity(tys.len());
  for ty in tys {
    let unfolded = ctx.env.unfold_type_alias(ty, ctx.ns);
    match unfolded.as_ref() {
      CalcitTypeAnnotation::Never => {}
      CalcitTypeAnnotation::Nil => {
        has_nil = true;
      }
      CalcitTypeAnnotation::Nullable(inner, _) => {
        has_nil = true;
        non_nil.push(inner.clone());
      }
      _ => non_nil.push(ty.clone()),
    }
  }
  if non_nil.is_empty() {
    return Some(Arc::new(if has_nil {
      CalcitTypeAnnotation::Nil
    } else {
      CalcitTypeAnnotation::Never
    }));
  }
  let base = join_homogeneous_elements(ctx, label, &non_nil, errors)?;
  if has_nil
    && !matches!(
      ctx.env.unfold_type_alias(&base, ctx.ns).as_ref(),
      CalcitTypeAnnotation::Nullable(_, _) | CalcitTypeAnnotation::Nil
    )
  {
    Some(Arc::new(CalcitTypeAnnotation::Nullable(
      base,
      crate::calcit::NullableOrigin::Inferred,
    )))
  } else {
    Some(base)
  }
}

pub(super) fn collect_shortcut_tail_payloads(
  expr: &TypedExpr,
  subst: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  unresolved_generics: &HashSet<String>,
  local_scope: &LocalScope,
  cont_out: &mut Vec<Arc<CalcitTypeAnnotation>>,
  shortcut_out: &mut Vec<Arc<CalcitTypeAnnotation>>,
) {
  let subst_ty = |t: &Arc<CalcitTypeAnnotation>| -> Arc<CalcitTypeAnnotation> {
    if subst.is_empty() {
      t.clone()
    } else {
      t.substitute_type_vars(subst)
    }
  };
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnum,
      args,
    } if args.len() == 2 => {
      let pay_ty = match &args[1].kind {
        TypedExprKind::Local { sym, idx } => local_scope
          .get(&(sym.clone(), *idx))
          .cloned()
          .unwrap_or_else(|| subst_ty(&args[1].ty)),
        _ => subst_ty(&args[1].ty),
      };
      if contains_dynamic_type(&pay_ty)
        || matches!(pay_ty.as_ref(), CalcitTypeAnnotation::Never)
        || mentions_any_type_var(&pay_ty, unresolved_generics)
      {
        return;
      }
      match &args[0].kind {
        TypedExprKind::Literal(TypedLiteral::Bool(false)) => cont_out.push(pay_ty),
        TypedExprKind::Literal(TypedLiteral::Bool(true)) => shortcut_out.push(pay_ty),
        _ => {
          cont_out.push(pay_ty.clone());
          shortcut_out.push(pay_ty);
        }
      }
    }
    TypedExprKind::Do(items) => {
      if let Some(tail) = items.last() {
        collect_shortcut_tail_payloads(tail, subst, unresolved_generics, local_scope, cont_out, shortcut_out);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      if let Some(tail) = body.last() {
        let mut inner_scope = local_scope.clone();
        let bind_ty = subst_ty(&binding.ty);
        let init_ty = subst_ty(&init.ty);
        let refined = if contains_dynamic_type(&bind_ty) && !contains_dynamic_type(&init_ty) {
          init_ty
        } else {
          bind_ty
        };
        inner_scope.insert((binding.sym.clone(), binding.idx), refined);
        collect_shortcut_tail_payloads(tail, subst, unresolved_generics, &inner_scope, cont_out, shortcut_out);
      }
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      collect_shortcut_tail_payloads(then_branch, subst, unresolved_generics, local_scope, cont_out, shortcut_out);
      collect_shortcut_tail_payloads(else_branch, subst, unresolved_generics, local_scope, cont_out, shortcut_out);
    }
    TypedExprKind::Match { arms, .. } => {
      for arm in arms {
        let mut arm_scope = local_scope.clone();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            arm_scope.insert((b.sym.clone(), b.idx), subst_ty(&b.ty));
          }
        }
        collect_shortcut_tail_payloads(&arm.body, subst, unresolved_generics, &arm_scope, cont_out, shortcut_out);
      }
    }
    _ => {}
  }
}

pub(super) fn collect_shortcut_payload_types(
  ctx: &FnVerifyCtx<'_, '_>,
  reducer_expr: &TypedExpr,
  cb_sig: &CalcitFnTypeAnnotation,
  init_ty: &Arc<CalcitTypeAnnotation>,
  elem_ty: &Arc<CalcitTypeAnnotation>,
  outer_scope: &LocalScope,
) -> (Vec<Arc<CalcitTypeAnnotation>>, Vec<Arc<CalcitTypeAnnotation>>) {
  let mut cont_out = Vec::new();
  let mut shortcut_out = Vec::new();
  match &reducer_expr.kind {
    TypedExprKind::Lambda(lambda) if !lambda.is_async && lambda.rest_param.is_none() && lambda.params.len() == 2 => {
      let Some(tail) = lambda.body.last() else {
        return (cont_out, shortcut_out);
      };
      let mut subst: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      if !cb_sig.generics.is_empty() {
        let _ = bind_generic_vars(ctx.env, &lambda.params[0].ty, init_ty, &cb_sig.generics, &mut subst, ctx.ns);
        let _ = bind_generic_vars(ctx.env, &lambda.params[1].ty, elem_ty, &cb_sig.generics, &mut subst, ctx.ns);
      }
      let unresolved: HashSet<String> = cb_sig
        .generics
        .iter()
        .map(|g| canonical_type_var_name(g).to_owned())
        .filter(|bare| !subst.contains_key(bare.as_str()) && !subst.contains_key(format!("'{bare}").as_str()))
        .collect();
      let mut fn_scope = outer_scope.clone();
      let p0_ty = if subst.is_empty() {
        lambda.params[0].ty.clone()
      } else {
        lambda.params[0].ty.substitute_type_vars(&subst)
      };
      let p1_ty = if subst.is_empty() {
        lambda.params[1].ty.clone()
      } else {
        lambda.params[1].ty.substitute_type_vars(&subst)
      };
      fn_scope.insert((lambda.params[0].sym.clone(), lambda.params[0].idx), p0_ty);
      fn_scope.insert((lambda.params[1].sym.clone(), lambda.params[1].idx), p1_ty);
      collect_shortcut_tail_payloads(tail, &subst, &unresolved, &fn_scope, &mut cont_out, &mut shortcut_out);
    }
    TypedExprKind::GlobalRef { ns, def, .. } => {
      if let Some(def_entry) = ctx.env.defs.get(&(ns.clone(), def.clone())).copied()
        && let TypedDefKind::Function(func) = &def_entry.kind
        && !func.is_async
        && func.rest_param.is_none()
        && func.params.len() == 2
        && let Some(tail) = func.body.last()
      {
        let mut subst: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
        if let Some(poly_sig) = ctx.env.resolve_to_fn(&def_entry.schema, ns.as_ref())
          && !poly_sig.generics.is_empty()
        {
          let _ = bind_generic_vars(ctx.env, &func.params[0].ty, init_ty, &poly_sig.generics, &mut subst, ns.as_ref());
          let _ = bind_generic_vars(ctx.env, &func.params[1].ty, elem_ty, &poly_sig.generics, &mut subst, ns.as_ref());
        }
        let unresolved: HashSet<String> = cb_sig
          .generics
          .iter()
          .map(|g| canonical_type_var_name(g).to_owned())
          .filter(|bare| !subst.contains_key(bare.as_str()) && !subst.contains_key(format!("'{bare}").as_str()))
          .collect();
        let mut fn_scope = LocalScope::new();
        let p0_ty = if subst.is_empty() {
          func.params[0].ty.clone()
        } else {
          func.params[0].ty.substitute_type_vars(&subst)
        };
        let p1_ty = if subst.is_empty() {
          func.params[1].ty.clone()
        } else {
          func.params[1].ty.substitute_type_vars(&subst)
        };
        fn_scope.insert((func.params[0].sym.clone(), func.params[0].idx), p0_ty);
        fn_scope.insert((func.params[1].sym.clone(), func.params[1].idx), p1_ty);
        collect_shortcut_tail_payloads(tail, &subst, &unresolved, &fn_scope, &mut cont_out, &mut shortcut_out);
      }
    }
    _ => {}
  }
  (cont_out, shortcut_out)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn typed_shortcut_payload_is_proven(
  ctx: &FnVerifyCtx<'_, '_>,
  reducer_expr: &TypedExpr,
  eff_cb: &CalcitFnTypeAnnotation,
  cont_acc_ty: &Arc<CalcitTypeAnnotation>,
  res_ty: &Arc<CalcitTypeAnnotation>,
  init_ty: &Arc<CalcitTypeAnnotation>,
  elem_ty: &Arc<CalcitTypeAnnotation>,
  outer_scope: &LocalScope,
) -> bool {
  if contains_dynamic_type(res_ty) || eff_cb.is_async_invocation() {
    return false;
  }
  match &reducer_expr.kind {
    TypedExprKind::Lambda(lambda) => {
      if lambda.is_async || lambda.rest_param.is_some() || lambda.params.len() != 2 {
        return false;
      }
      if matches!(eff_cb.return_type.as_ref(), CalcitTypeAnnotation::Never) {
        return true;
      }
      let Some(tail) = lambda.body.last() else {
        return false;
      };
      let mut subst: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      if let Some(poly_sig) = ctx.env.resolve_to_fn(&reducer_expr.ty, ctx.ns)
        && !poly_sig.generics.is_empty()
      {
        let _ = bind_generic_vars(ctx.env, &lambda.params[0].ty, cont_acc_ty, &poly_sig.generics, &mut subst, ctx.ns);
        let _ = bind_generic_vars(ctx.env, &lambda.params[0].ty, init_ty, &poly_sig.generics, &mut subst, ctx.ns);
        let _ = bind_generic_vars(ctx.env, &lambda.params[1].ty, elem_ty, &poly_sig.generics, &mut subst, ctx.ns);
      }
      let mut fn_scope = outer_scope.clone();
      let p0_ty = if subst.is_empty() {
        lambda.params[0].ty.clone()
      } else {
        lambda.params[0].ty.substitute_type_vars(&subst)
      };
      let p1_ty = if subst.is_empty() {
        lambda.params[1].ty.clone()
      } else {
        lambda.params[1].ty.substitute_type_vars(&subst)
      };
      fn_scope.insert((lambda.params[0].sym.clone(), lambda.params[0].idx), p0_ty);
      fn_scope.insert((lambda.params[1].sym.clone(), lambda.params[1].idx), p1_ty);
      typed_shortcut_tail_is_proven(ctx, tail, cont_acc_ty, res_ty, &subst, &fn_scope)
    }
    TypedExprKind::GlobalRef { ns, def, .. } => {
      let Some(def_entry) = ctx.env.defs.get(&(ns.clone(), def.clone())).copied() else {
        return false;
      };
      let TypedDefKind::Function(func) = &def_entry.kind else {
        return false;
      };
      if func.is_async || func.rest_param.is_some() || func.params.len() != 2 {
        return false;
      }
      if matches!(eff_cb.return_type.as_ref(), CalcitTypeAnnotation::Never) {
        return true;
      }
      let Some(tail) = func.body.last() else {
        return false;
      };
      let mut subst: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      if let Some(poly_sig) = ctx.env.resolve_to_fn(&def_entry.schema, ns.as_ref())
        && !poly_sig.generics.is_empty()
      {
        let _ = bind_generic_vars(
          ctx.env,
          &func.params[0].ty,
          cont_acc_ty,
          &poly_sig.generics,
          &mut subst,
          ns.as_ref(),
        );
        let _ = bind_generic_vars(ctx.env, &func.params[0].ty, init_ty, &poly_sig.generics, &mut subst, ns.as_ref());
        let _ = bind_generic_vars(ctx.env, &func.params[1].ty, elem_ty, &poly_sig.generics, &mut subst, ns.as_ref());
      }
      let mut fn_scope = LocalScope::new();
      let p0_ty = if subst.is_empty() {
        func.params[0].ty.clone()
      } else {
        func.params[0].ty.substitute_type_vars(&subst)
      };
      let p1_ty = if subst.is_empty() {
        func.params[1].ty.clone()
      } else {
        func.params[1].ty.substitute_type_vars(&subst)
      };
      fn_scope.insert((func.params[0].sym.clone(), func.params[0].idx), p0_ty);
      fn_scope.insert((func.params[1].sym.clone(), func.params[1].idx), p1_ty);
      let callee_ctx = FnVerifyCtx {
        env: ctx.env,
        ns: ns.as_ref(),
        owner: ctx.owner,
        recur_target: Some(func),
        type_var_bounds: ctx.type_var_bounds.clone(),
        js_target_mode: ctx.js_target_mode,
        allow_decode_dyn: ctx.allow_decode_dyn,
      };
      typed_shortcut_tail_is_proven(&callee_ctx, tail, cont_acc_ty, res_ty, &subst, &fn_scope)
    }
    _ => matches!(eff_cb.return_type.as_ref(), CalcitTypeAnnotation::Never),
  }
}

pub(super) fn mentions_any_type_var(ty: &CalcitTypeAnnotation, targets: &HashSet<String>) -> bool {
  if targets.is_empty() {
    return false;
  }
  match ty {
    CalcitTypeAnnotation::TypeVar(v) => targets.contains(canonical_type_var_name(v)),
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Variadic(inner)
    | CalcitTypeAnnotation::Nullable(inner, _) => mentions_any_type_var(inner, targets),
    CalcitTypeAnnotation::Map(k, v) => mentions_any_type_var(k, targets) || mentions_any_type_var(v, targets),
    CalcitTypeAnnotation::Tuple(xs)
    | CalcitTypeAnnotation::Struct(_, xs)
    | CalcitTypeAnnotation::Enum(_, xs)
    | CalcitTypeAnnotation::TypeRef(_, xs) => xs.iter().any(|x| mentions_any_type_var(x, targets)),
    CalcitTypeAnnotation::Fn(sig) => {
      sig.arg_types.iter().any(|a| mentions_any_type_var(a, targets))
        || sig.rest_type.as_deref().is_some_and(|r| mentions_any_type_var(r, targets))
        || mentions_any_type_var(&sig.return_type, targets)
    }
    _ => false,
  }
}

/// Instantiate a polymorphic callback `poly` against an expected parameter signature.
/// The callback's generics are first renamed apart (so `'T` in `identity` never collides with a
/// callee's `'T`), then bound from the expected parameter types that do not mention unsolved callee
/// generics (allowing rigid enclosing type parameters like `'C` with `:where` bounds).
pub(super) fn instantiate_poly_fn_against(
  ctx: &FnVerifyCtx<'_, '_>,
  poly: &CalcitFnTypeAnnotation,
  expected: &CalcitFnTypeAnnotation,
  unsolved_callee_generics: &HashSet<String>,
  arg_slot: usize,
  allow_unbound_cb_params: bool,
) -> Option<CalcitFnTypeAnnotation> {
  let env = ctx.env;
  let current_ns = ctx.ns;
  let mut renaming: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let mut fresh_names: Vec<Arc<str>> = Vec::with_capacity(poly.generics.len());
  for g in poly.generics.iter() {
    let bare = canonical_type_var_name(g);
    let fresh: Arc<str> = Arc::from(format!("#cb{arg_slot}_{bare}"));
    let fresh_ty = Arc::new(CalcitTypeAnnotation::TypeVar(fresh.clone()));
    renaming.insert(g.clone(), fresh_ty.clone());
    renaming.insert(Arc::from(bare), fresh_ty.clone());
    renaming.insert(Arc::from(format!("'{bare}")), fresh_ty);
    fresh_names.push(fresh);
  }
  let fresh_args: Vec<Arc<CalcitTypeAnnotation>> = poly.arg_types.iter().map(|a| a.substitute_type_vars(&renaming)).collect();
  let fresh_rest = poly.rest_type.as_ref().map(|r| r.substitute_type_vars(&renaming));
  let fresh_ret = poly.return_type.substitute_type_vars(&renaming);

  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (idx, expected_param) in expected.arg_types.iter().enumerate() {
    if mentions_any_type_var(expected_param, unsolved_callee_generics)
      || (!ctx.allow_decode_dyn && contains_dynamic_type(expected_param))
    {
      continue;
    }
    let Some(tmpl) = fresh_args.get(idx).or(fresh_rest.as_ref()) else {
      break;
    };
    if !bind_generic_vars(env, tmpl, expected_param, &fresh_names, &mut bindings, current_ns) {
      return None;
    }
  }
  if !mentions_any_type_var(&expected.return_type, unsolved_callee_generics)
    && (!ctx.allow_decode_dyn && !contains_dynamic_type(&expected.return_type) || ctx.allow_decode_dyn)
    && !is_any_enum_type(&expected.return_type)
    && !bind_generic_vars(env, &fresh_ret, &expected.return_type, &fresh_names, &mut bindings, current_ns)
  {
    return None;
  }
  let fresh_set: HashSet<String> = fresh_names.iter().map(|f| canonical_type_var_name(f).to_owned()).collect();
  let inst_ret = fresh_ret.substitute_type_vars(&bindings);
  if mentions_any_type_var(&inst_ret, &fresh_set) {
    return None;
  }
  let inst_args: Vec<Arc<CalcitTypeAnnotation>> = fresh_args.iter().map(|a| a.substitute_type_vars(&bindings)).collect();
  let inst_rest = fresh_rest.as_ref().map(|r| r.substitute_type_vars(&bindings));
  if !allow_unbound_cb_params
    && (inst_args.iter().any(|a| mentions_any_type_var(a, &fresh_set))
      || inst_rest.as_ref().is_some_and(|r| mentions_any_type_var(r, &fresh_set)))
  {
    return None;
  }
  for wb in poly.where_bounds.iter() {
    let bare = canonical_type_var_name(&wb.name);
    let fresh_key = format!("#cb{arg_slot}_{bare}");
    if let Some(bound_ty) = bindings.get(fresh_key.as_str()) {
      for req in wb.traits.iter() {
        if !env.type_implements_trait(bound_ty, req, current_ns, &ctx.type_var_bounds) {
          return None;
        }
      }
    }
  }
  let mut inst = poly.clone();
  inst.generics = Arc::new(vec![]);
  inst.where_bounds = Arc::new(vec![]);
  inst.arg_types = inst_args;
  inst.rest_type = inst_rest;
  inst.return_type = inst_ret;
  Some(inst)
}

pub(super) fn check_where_bounds(
  ctx: &FnVerifyCtx<'_, '_>,
  where_bounds: &[CalcitGenericBound],
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) {
  for bound in where_bounds {
    let canon = canonical_type_var_name(&bound.name);
    let Some(bound_ty) = bindings.get(canon).or_else(|| bindings.get(&bound.name)) else {
      continue;
    };
    for req_trait in bound.traits.iter() {
      if !ctx.env.type_implements_trait(bound_ty, req_trait, ctx.ns, &ctx.type_var_bounds) {
        push_err(
          errors,
          ctx.owner,
          CoreLintErrorKind::InvalidTraitOp,
          format!(
            "{label} type argument `{}` for `{}` does not satisfy `:where` bound `{}`",
            bound_ty.to_brief_string(),
            bound.name,
            req_trait.name
          ),
        );
      }
    }
  }
}

/// Match `template` against `actual` to bind declared generic variables in
/// `generics`. When the same generic variable is bound multiple times, computes
/// their least upper bound (`join_types`); returns `false` if two occurrences
/// bind incompatible types (e.g. `= 1 "oops"` for `Fn T (& T) -> Bool`).
pub(super) fn bind_generic_vars(
  env: &CoreLintEnv<'_>,
  template: &CalcitTypeAnnotation,
  actual: &Arc<CalcitTypeAnnotation>,
  generics: &[Arc<str>],
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  current_ns: &str,
) -> bool {
  let unfolded_tmpl = env.unfold_raw(template, current_ns);
  let unfolded_actual = env.unfold_type_alias(actual, current_ns);
  match unfolded_tmpl.as_ref() {
    CalcitTypeAnnotation::TypeVar(name) if generics.iter().any(|g| canonical_type_var_name(g) == canonical_type_var_name(name)) => {
      let bare = canonical_type_var_name(name);
      let bare_key: Arc<str> = Arc::from(bare);
      let ticked_key: Arc<str> = Arc::from(format!("'{bare}"));
      if let Some(existing) = bindings.get(&bare_key).or_else(|| bindings.get(&ticked_key)) {
        if existing == actual {
          return true;
        }
        let Some(joined) = env.join_types(existing, actual, current_ns) else {
          return false;
        };
        bindings.insert(bare_key, joined.clone());
        bindings.insert(ticked_key, joined);
      } else {
        bindings.insert(bare_key, actual.clone());
        bindings.insert(ticked_key, actual.clone());
      }
      true
    }
    CalcitTypeAnnotation::List(t_inner) => match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::List(a_inner) => bind_generic_vars(env, t_inner, a_inner, generics, bindings, current_ns),
      CalcitTypeAnnotation::Tuple(slots) => {
        if let Some(elem) = CalcitTypeAnnotation::homogeneous_tuple_item(slots) {
          bind_generic_vars(env, t_inner, elem, generics, bindings, current_ns)
        } else {
          true
        }
      }
      CalcitTypeAnnotation::Never => true,
      _ => true,
    },
    CalcitTypeAnnotation::Set(t_inner) => match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Set(a_inner) => bind_generic_vars(env, t_inner, a_inner, generics, bindings, current_ns),
      CalcitTypeAnnotation::Never => true,
      _ => true,
    },
    CalcitTypeAnnotation::Ref(t_inner, _) => match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Ref(a_inner, _) => bind_generic_vars(env, t_inner, a_inner, generics, bindings, current_ns),
      _ => true,
    },
    CalcitTypeAnnotation::Variadic(t_inner) => bind_generic_vars(env, t_inner, actual, generics, bindings, current_ns),
    CalcitTypeAnnotation::Nullable(t_inner, o1) => match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Nullable(a_inner, o2) if o1 == o2 => {
        bind_generic_vars(env, t_inner, a_inner, generics, bindings, current_ns)
      }
      _ => true,
    },
    CalcitTypeAnnotation::Map(tk, tv) => match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Map(ak, av) => {
        bind_generic_vars(env, tk, ak, generics, bindings, current_ns) && bind_generic_vars(env, tv, av, generics, bindings, current_ns)
      }
      _ => true,
    },
    CalcitTypeAnnotation::Tuple(t_items) => match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Tuple(a_items) if t_items.len() == a_items.len() => t_items
        .iter()
        .zip(a_items.iter())
        .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns)),
      _ => true,
    },
    CalcitTypeAnnotation::Struct(_, t_args) => {
      if let Some((_, a_args)) = env.resolve_struct(&unfolded_actual, current_ns)
        && t_args.len() == a_args.len()
      {
        return t_args
          .iter()
          .zip(a_args.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns));
      }
      true
    }
    CalcitTypeAnnotation::Enum(_, t_args) => {
      if let Some((_, a_args)) = env.resolve_enum(&unfolded_actual, current_ns)
        && t_args.len() == a_args.len()
      {
        return t_args
          .iter()
          .zip(a_args.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns));
      }
      true
    }
    CalcitTypeAnnotation::TypeRef(_, t_args) if !t_args.is_empty() => {
      if let Some((_, a_args)) = env.resolve_struct(&unfolded_actual, current_ns)
        && t_args.len() == a_args.len()
      {
        return t_args
          .iter()
          .zip(a_args.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns));
      }
      if let Some((_, a_args)) = env.resolve_enum(&unfolded_actual, current_ns)
        && t_args.len() == a_args.len()
      {
        return t_args
          .iter()
          .zip(a_args.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns));
      }
      true
    }
    CalcitTypeAnnotation::Fn(t_sig) => {
      if let Some(a_sig) = env.resolve_to_fn(&unfolded_actual, current_ns)
        && t_sig.arg_types.len() == a_sig.arg_types.len()
      {
        let args_ok = t_sig
          .arg_types
          .iter()
          .zip(a_sig.arg_types.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns));
        let ret_ok = bind_generic_vars(env, &t_sig.return_type, &a_sig.return_type, generics, bindings, current_ns);
        return args_ok && ret_ok;
      }
      true
    }
    _ => true,
  }
}

pub(super) fn extract_non_negative_int_literal(expr: &TypedExpr) -> Option<usize> {
  if let TypedExprKind::Literal(crate::typed_ir::TypedLiteral::Number(n)) = &expr.kind
    && *n >= 0.0
    && n.fract() == 0.0
  {
    Some(*n as usize)
  } else {
    None
  }
}

pub(super) fn build_enum_type_var_subst(
  enum_def: &CalcitEnumDef,
  type_args: &[Arc<CalcitTypeAnnotation>],
) -> HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> {
  let mut subst = HashMap::new();
  for (g, arg) in enum_def.generics().iter().zip(type_args.iter()) {
    let bare = canonical_type_var_name(g);
    subst.insert(g.clone(), arg.clone());
    subst.insert(Arc::from(bare), arg.clone());
    subst.insert(Arc::from(format!("'{bare}")), arg.clone());
  }
  subst
}

pub(super) fn substitute_enum_slot_ty(
  slot_ty: &Arc<CalcitTypeAnnotation>,
  subst: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> Arc<CalcitTypeAnnotation> {
  if subst.is_empty() {
    slot_ty.clone()
  } else {
    slot_ty.substitute_type_vars(subst)
  }
}

pub(super) fn resolve_enum_homogeneous_slot_type(
  ctx: &FnVerifyCtx<'_, '_>,
  enum_def: &CalcitEnumDef,
  type_args: &[Arc<CalcitTypeAnnotation>],
  lit_idx: Option<usize>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if lit_idx == Some(0) {
    return Some(Arc::new(CalcitTypeAnnotation::Tag));
  }
  let subst = build_enum_type_var_subst(enum_def, type_args);
  let candidates: Vec<Arc<CalcitTypeAnnotation>> = if let Some(k) = lit_idx {
    let slot = k - 1;
    enum_def
      .variants()
      .iter()
      .filter_map(|v| v.payload_types().get(slot).map(|pt| substitute_enum_slot_ty(pt, &subst)))
      .collect()
  } else {
    enum_def
      .variants()
      .iter()
      .flat_map(|v| v.payload_types().iter().map(|pt| substitute_enum_slot_ty(pt, &subst)))
      .collect()
  };
  let mut acc: Option<Arc<CalcitTypeAnnotation>> = None;
  for cand in candidates {
    acc = Some(match acc {
      None => cand,
      Some(prev) => ctx.env.join_types(&prev, &cand, ctx.ns)?,
    });
  }
  acc
}

pub(super) fn infer_buflist_elem_ty_for_lint(
  ctx: &FnVerifyCtx<'_, '_>,
  target_sym: &str,
  target_idx: u16,
  init_args: &[TypedExpr],
  body: &[TypedExpr],
  scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
) -> Arc<CalcitTypeAnnotation> {
  let mut elems: Vec<Arc<CalcitTypeAnnotation>> = init_args.iter().map(|a| a.ty.clone()).collect();
  for expr in body {
    collect_buflist_pushes_for_lint(ctx, expr, target_sym, target_idx, scope, &mut elems);
  }
  let mut acc = Arc::new(CalcitTypeAnnotation::Never);
  for el in elems {
    if let Some(joined) = ctx.env.join_types(&acc, &el, ctx.ns) {
      acc = joined;
    }
  }
  acc
}

pub(super) fn collect_buflist_pushes_for_lint(
  ctx: &FnVerifyCtx<'_, '_>,
  expr: &TypedExpr,
  target_sym: &str,
  target_idx: u16,
  scope: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>,
  out: &mut Vec<Arc<CalcitTypeAnnotation>>,
) {
  let resolve_expr_ty = |e: &TypedExpr, sc: &HashMap<(Arc<str>, u16), Arc<CalcitTypeAnnotation>>| -> Arc<CalcitTypeAnnotation> {
    if let TypedExprKind::Local { sym, idx } = &e.kind
      && let Some(t) = sc.get(&(sym.clone(), *idx))
    {
      return t.clone();
    }
    e.ty.clone()
  };
  match &expr.kind {
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeBufListPush,
      args,
    } => {
      if args.len() == 2
        && matches!(&args[0].kind, TypedExprKind::Local { sym, idx } if sym.as_ref() == target_sym && *idx == target_idx)
      {
        let pushed_ty = resolve_expr_ty(&args[1], scope);
        if !contains_dynamic_type(&pushed_ty) {
          out.push(pushed_ty);
        }
      }
      for a in args {
        collect_buflist_pushes_for_lint(ctx, a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::CallProc {
      proc: CalcitProc::NativeBufListConcat,
      args,
    } => {
      if args.len() == 2
        && matches!(&args[0].kind, TypedExprKind::Local { sym, idx } if sym.as_ref() == target_sym && *idx == target_idx)
      {
        let list_ty = resolve_expr_ty(&args[1], scope);
        if let CalcitTypeAnnotation::List(inner) = ctx.env.unfold_type_alias(&list_ty, ctx.ns).as_ref()
          && !contains_dynamic_type(inner)
        {
          out.push(inner.clone());
        }
      }
      for a in args {
        collect_buflist_pushes_for_lint(ctx, a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      collect_buflist_pushes_for_lint(ctx, init, target_sym, target_idx, scope, out);
      if binding.sym.as_ref() == target_sym && binding.idx == target_idx {
        return;
      }
      let mut next_scope = scope.clone();
      next_scope.insert((binding.sym.clone(), binding.idx), binding.ty.clone());
      for b in body {
        collect_buflist_pushes_for_lint(ctx, b, target_sym, target_idx, &next_scope, out);
      }
    }
    TypedExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      collect_buflist_pushes_for_lint(ctx, cond, target_sym, target_idx, scope, out);
      collect_buflist_pushes_for_lint(ctx, then_branch, target_sym, target_idx, scope, out);
      collect_buflist_pushes_for_lint(ctx, else_branch, target_sym, target_idx, scope, out);
    }
    TypedExprKind::Do(xs)
    | TypedExprKind::Recur(xs)
    | TypedExprKind::CallDirect { args: xs, .. }
    | TypedExprKind::CallProc { args: xs, .. }
    | TypedExprKind::ListLiteral { elements: xs, .. }
    | TypedExprKind::TupleLiteral { elements: xs }
    | TypedExprKind::SetLiteral { elements: xs, .. } => {
      for x in xs {
        collect_buflist_pushes_for_lint(ctx, x, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::CallDynamic { callee, args } => {
      collect_buflist_pushes_for_lint(ctx, callee, target_sym, target_idx, scope, out);
      for a in args {
        collect_buflist_pushes_for_lint(ctx, a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::CallMethod { receiver, args, .. } => {
      collect_buflist_pushes_for_lint(ctx, receiver, target_sym, target_idx, scope, out);
      for a in args {
        collect_buflist_pushes_for_lint(ctx, a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::TraitCall {
      trait_ref, receiver, args, ..
    } => {
      collect_buflist_pushes_for_lint(ctx, trait_ref, target_sym, target_idx, scope, out);
      collect_buflist_pushes_for_lint(ctx, receiver, target_sym, target_idx, scope, out);
      for a in args {
        collect_buflist_pushes_for_lint(ctx, a, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::Match { scrutinee, arms, .. } => {
      collect_buflist_pushes_for_lint(ctx, scrutinee, target_sym, target_idx, scope, out);
      for arm in arms {
        collect_buflist_pushes_for_lint(ctx, &arm.body, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::Lambda(f) => {
      if f.params.iter().any(|p| p.sym.as_ref() == target_sym && p.idx == target_idx) {
        return;
      }
      let mut next_scope = scope.clone();
      for p in &f.params {
        next_scope.insert((p.sym.clone(), p.idx), p.ty.clone());
      }
      if let Some(rp) = &f.rest_param {
        next_scope.insert((rp.sym.clone(), rp.idx), rp.ty.clone());
      }
      for item in &f.body {
        collect_buflist_pushes_for_lint(ctx, item, target_sym, target_idx, &next_scope, out);
      }
    }
    TypedExprKind::StructConstruct { fields, .. } => {
      for (_, v) in fields {
        collect_buflist_pushes_for_lint(ctx, v, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::StructFieldGet { target, .. }
    | TypedExprKind::TupleNth { tuple: target, .. }
    | TypedExprKind::DynBox { value: target, .. }
    | TypedExprKind::AnyBox { value: target, .. }
    | TypedExprKind::AnyDowncast { boxed: target, .. } => {
      collect_buflist_pushes_for_lint(ctx, target, target_sym, target_idx, scope, out)
    }
    TypedExprKind::StructFieldUpdate { target, updates } => {
      collect_buflist_pushes_for_lint(ctx, target, target_sym, target_idx, scope, out);
      for u in updates {
        collect_buflist_pushes_for_lint(ctx, &u.value, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::EnumConstruct { payloads, .. } => {
      for p in payloads {
        collect_buflist_pushes_for_lint(ctx, p, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::MapLiteral { entries, .. } => {
      for (k, v) in entries {
        collect_buflist_pushes_for_lint(ctx, k, target_sym, target_idx, scope, out);
        collect_buflist_pushes_for_lint(ctx, v, target_sym, target_idx, scope, out);
      }
    }
    TypedExprKind::ResetRef { target, value } => {
      collect_buflist_pushes_for_lint(ctx, target, target_sym, target_idx, scope, out);
      collect_buflist_pushes_for_lint(ctx, value, target_sym, target_idx, scope, out);
    }
    TypedExprKind::JsHostBoundary(op) => {
      op.for_each_child(|c| collect_buflist_pushes_for_lint(ctx, c, target_sym, target_idx, scope, out))
    }
    TypedExprKind::Literal(_)
    | TypedExprKind::Local { .. }
    | TypedExprKind::GlobalRef { .. }
    | TypedExprKind::TypeValue(_)
    | TypedExprKind::Opaque(_) => {}
  }
}
