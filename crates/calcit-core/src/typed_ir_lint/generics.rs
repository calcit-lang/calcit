//! Polymorphic generic binding, `where`-bound checking, and shortcut/nullable proof analysis.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CalcitFnTypeAnnotation, CalcitGenericBound, CalcitProc, CalcitTypeAnnotation};
use crate::typed_ir::{TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedMatchPattern};

use super::CoreLintError;
use super::defs::{FnVerifyCtx, LocalScope};
use super::env::CoreLintEnv;
use super::methods::{join_homogeneous_elements, unsolved_generic_names};
use super::subtype::{canonical_type_var_name, contains_dynamic_type};

pub(super) fn insert_type_var_binding(
  map: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  raw_name: &Arc<str>,
  ty: Arc<CalcitTypeAnnotation>,
) {
  let bare = canonical_type_var_name(raw_name);
  map.insert(raw_name.clone(), ty.clone());
  map.insert(Arc::from(bare), ty.clone());
  map.insert(Arc::from(format!("'{bare}")), ty);
}

pub(super) fn build_type_var_subst(
  generics: &[Arc<str>],
  type_args: &[Arc<CalcitTypeAnnotation>],
) -> HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> {
  let mut subst = HashMap::new();
  for (g, arg) in generics.iter().zip(type_args.iter()) {
    insert_type_var_binding(&mut subst, g, arg.clone());
  }
  subst
}

pub(super) fn substitute_fn_sig_types(
  sig: &CalcitFnTypeAnnotation,
  subst: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  free_only: bool,
) -> CalcitFnTypeAnnotation {
  let apply = |t: &Arc<CalcitTypeAnnotation>| {
    if free_only {
      t.substitute_free_type_vars(subst)
    } else {
      t.substitute_type_vars(subst)
    }
  };
  let mut out = sig.clone();
  out.arg_types = sig.arg_types.iter().map(apply).collect();
  out.rest_type = sig.rest_type.as_ref().map(apply);
  out.return_type = apply(&sig.return_type);
  out
}

pub(super) fn subst_opt(
  ty: &Arc<CalcitTypeAnnotation>,
  subst: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> Arc<CalcitTypeAnnotation> {
  if subst.is_empty() {
    ty.clone()
  } else {
    ty.substitute_type_vars(subst)
  }
}

fn resolve_local_or_subst(
  expr: &TypedExpr,
  subst: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  local_scope: &LocalScope,
) -> Arc<CalcitTypeAnnotation> {
  if let TypedExprKind::Local { sym, idx } = &expr.kind
    && let Some(ty) = local_scope.get(&(sym.clone(), *idx))
  {
    return ty.clone();
  }
  subst_opt(&expr.ty, subst)
}

fn visit_shortcut_tails<F>(
  expr: &TypedExpr,
  subst: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  local_scope: &LocalScope,
  on_leaf: &mut F,
) where
  F: FnMut(&TypedExpr, &LocalScope),
{
  if matches!(subst_opt(&expr.ty, subst).as_ref(), CalcitTypeAnnotation::Never) {
    return;
  }
  match &expr.kind {
    TypedExprKind::Do(items) => {
      if let Some(tail) = items.last() {
        visit_shortcut_tails(tail, subst, local_scope, on_leaf);
      }
    }
    TypedExprKind::Let { binding, init, body } => {
      let Some(tail) = body.last() else { return };
      let mut inner_scope = local_scope.clone();
      let bind_ty = subst_opt(&binding.ty, subst);
      let init_ty = subst_opt(&init.ty, subst);
      let refined = if contains_dynamic_type(&bind_ty) && !contains_dynamic_type(&init_ty) {
        init_ty
      } else {
        bind_ty
      };
      inner_scope.insert((binding.sym.clone(), binding.idx), refined);
      visit_shortcut_tails(tail, subst, &inner_scope, on_leaf);
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      visit_shortcut_tails(then_branch, subst, local_scope, on_leaf);
      visit_shortcut_tails(else_branch, subst, local_scope, on_leaf);
    }
    TypedExprKind::Match { arms, .. } => {
      for arm in arms {
        let mut arm_scope = local_scope.clone();
        if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
          for b in bindings {
            arm_scope.insert((b.sym.clone(), b.idx), subst_opt(&b.ty, subst));
          }
        }
        visit_shortcut_tails(&arm.body, subst, &arm_scope, on_leaf);
      }
    }
    _ => on_leaf(expr, local_scope),
  }
}

pub(super) struct ShortcutAnalysis {
  pub(super) cont_tys: Vec<Arc<CalcitTypeAnnotation>>,
  pub(super) shortcut_tys: Vec<Arc<CalcitTypeAnnotation>>,
  pub(super) all_valid_leaves: bool,
  pub(super) callee_ns: String,
}

pub(super) fn analyze_shortcut_reducer(
  ctx: &FnVerifyCtx<'_, '_>,
  reducer_expr: &TypedExpr,
  poly_generics_override: Option<&[Arc<str>]>,
  extra_acc_ty: Option<&Arc<CalcitTypeAnnotation>>,
  init_ty: &Arc<CalcitTypeAnnotation>,
  elem_ty: &Arc<CalcitTypeAnnotation>,
  outer_scope: &LocalScope,
) -> Option<ShortcutAnalysis> {
  let (func, callee_ns, poly_generics, mut fn_scope): (&TypedFn, String, Vec<Arc<str>>, LocalScope) = match &reducer_expr.kind {
    TypedExprKind::Lambda(lambda) => {
      let generics = poly_generics_override
        .map(|g| g.to_vec())
        .or_else(|| ctx.env.resolve_to_fn(&reducer_expr.ty, ctx.ns).map(|s| s.generics.as_ref().clone()))
        .unwrap_or_default();
      (lambda, ctx.ns.to_owned(), generics, outer_scope.clone())
    }
    TypedExprKind::GlobalRef { ns, def, .. } => {
      let def_entry = ctx.env.defs.get(&(ns.clone(), def.clone())).copied()?;
      let TypedDefKind::Function(func) = &def_entry.kind else {
        return None;
      };
      let generics = ctx
        .env
        .resolve_to_fn(&def_entry.schema, ns.as_ref())
        .map(|s| s.generics.as_ref().clone())
        .unwrap_or_default();
      (func, ns.to_string(), generics, LocalScope::new())
    }
    _ => return None,
  };
  if func.is_async || func.rest_param.is_some() || func.params.len() != 2 {
    return None;
  }
  let tail = func.body.last()?;
  let mut subst = HashMap::new();
  if !poly_generics.is_empty() {
    if let Some(cont_acc) = extra_acc_ty {
      let _ = bind_generic_vars(ctx.env, &func.params[0].ty, cont_acc, &poly_generics, &mut subst, &callee_ns);
    }
    let _ = bind_generic_vars(ctx.env, &func.params[0].ty, init_ty, &poly_generics, &mut subst, &callee_ns);
    let _ = bind_generic_vars(ctx.env, &func.params[1].ty, elem_ty, &poly_generics, &mut subst, &callee_ns);
  }
  for p in &func.params {
    fn_scope.insert((p.sym.clone(), p.idx), subst_opt(&p.ty, &subst));
  }
  let unresolved = unsolved_generic_names(&poly_generics, &subst);
  let (mut cont_tys, mut shortcut_tys) = (Vec::new(), Vec::new());
  let mut all_valid_leaves = true;
  visit_shortcut_tails(tail, &subst, &fn_scope, &mut |leaf, scope| {
    let TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnum,
      args,
    } = &leaf.kind
    else {
      all_valid_leaves = false;
      return;
    };
    if args.len() != 2 {
      all_valid_leaves = false;
      return;
    }
    let ctrl_ty = resolve_local_or_subst(&args[0], &subst, scope);
    let pay_ty = resolve_local_or_subst(&args[1], &subst, scope);
    if contains_dynamic_type(&pay_ty) || !ctx.env.is_subtype(&ctrl_ty, &CalcitTypeAnnotation::Bool, &callee_ns) {
      all_valid_leaves = false;
      return;
    }
    if !matches!(pay_ty.as_ref(), CalcitTypeAnnotation::Never) && !mentions_any_type_var(&pay_ty, &unresolved) {
      match &args[0].kind {
        TypedExprKind::Literal(TypedLiteral::Bool(false)) => cont_tys.push(pay_ty),
        TypedExprKind::Literal(TypedLiteral::Bool(true)) => shortcut_tys.push(pay_ty),
        _ => {
          cont_tys.push(pay_ty.clone());
          shortcut_tys.push(pay_ty);
        }
      }
    }
  });
  Some(ShortcutAnalysis {
    cont_tys,
    shortcut_tys,
    all_valid_leaves,
    callee_ns,
  })
}

pub(super) fn join_nullable_aware(
  ctx: &FnVerifyCtx<'_, '_>,
  label: &str,
  tys: &[Arc<CalcitTypeAnnotation>],
  errors: &mut Vec<CoreLintError>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let (mut has_nil, mut non_nil) = (false, Vec::with_capacity(tys.len()));
  for ty in tys {
    match ctx.env.unfold_type_alias(ty, ctx.ns).as_ref() {
      CalcitTypeAnnotation::Never => {}
      CalcitTypeAnnotation::Nil => has_nil = true,
      CalcitTypeAnnotation::Nullable(inner) => {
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
      CalcitTypeAnnotation::Nullable(_) | CalcitTypeAnnotation::Nil
    )
  {
    Some(Arc::new(CalcitTypeAnnotation::Nullable(base)))
  } else {
    Some(base)
  }
}

pub(super) fn mentions_any_type_var(ty: &CalcitTypeAnnotation, targets: &HashSet<String>) -> bool {
  !targets.is_empty()
    && ty.any_component(|node| matches!(node, CalcitTypeAnnotation::TypeVar(v) if targets.contains(canonical_type_var_name(v))))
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
  let (env, current_ns) = (ctx.env, ctx.ns);
  let mut renaming = HashMap::new();
  let mut fresh_names: Vec<Arc<str>> = Vec::with_capacity(poly.generics.len());
  for g in poly.generics.iter() {
    let fresh: Arc<str> = Arc::from(format!("#cb{arg_slot}_{}", canonical_type_var_name(g)));
    insert_type_var_binding(&mut renaming, g, Arc::new(CalcitTypeAnnotation::TypeVar(fresh.clone())));
    fresh_names.push(fresh);
  }
  let fresh_sig = substitute_fn_sig_types(poly, &renaming, false);

  let mut bindings = HashMap::new();
  for (idx, expected_param) in expected.arg_types.iter().enumerate() {
    if mentions_any_type_var(expected_param, unsolved_callee_generics)
      || (!ctx.allow_decode_dyn && contains_dynamic_type(expected_param))
    {
      continue;
    }
    let Some(tmpl) = fresh_sig.arg_types.get(idx).or(fresh_sig.rest_type.as_ref()) else {
      break;
    };
    if !bind_generic_vars(env, tmpl, expected_param, &fresh_names, &mut bindings, current_ns) {
      return None;
    }
  }
  if !mentions_any_type_var(&expected.return_type, unsolved_callee_generics)
    && (ctx.allow_decode_dyn || !contains_dynamic_type(&expected.return_type))
    && !expected.return_type.is_any_enum_family()
    && !bind_generic_vars(
      env,
      &fresh_sig.return_type,
      &expected.return_type,
      &fresh_names,
      &mut bindings,
      current_ns,
    )
  {
    return None;
  }
  let fresh_set: HashSet<String> = fresh_names.iter().map(|f| canonical_type_var_name(f).to_owned()).collect();
  let mut inst = substitute_fn_sig_types(&fresh_sig, &bindings, false);
  if mentions_any_type_var(&inst.return_type, &fresh_set)
    || (!allow_unbound_cb_params
      && (inst.arg_types.iter().any(|a| mentions_any_type_var(a, &fresh_set))
        || inst.rest_type.as_ref().is_some_and(|r| mentions_any_type_var(r, &fresh_set))))
  {
    return None;
  }
  for wb in poly.where_bounds.iter() {
    let fresh_key = format!("#cb{arg_slot}_{}", canonical_type_var_name(&wb.name));
    if let Some(bound_ty) = bindings.get(fresh_key.as_str())
      && !wb
        .traits
        .iter()
        .all(|req| env.type_implements_trait(bound_ty, req, current_ns, &ctx.type_var_bounds))
    {
      return None;
    }
  }
  inst.generics = Arc::new(vec![]);
  inst.where_bounds = Arc::new(vec![]);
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
        ctx.trait_err(
          errors,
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
      if let Some(existing) = bindings.get(bare).or_else(|| bindings.get(format!("'{bare}").as_str())) {
        if existing == actual {
          return true;
        }
        let Some(joined) = env.join_types(existing, actual, current_ns) else {
          return false;
        };
        insert_type_var_binding(bindings, name, joined);
      } else {
        insert_type_var_binding(bindings, name, actual.clone());
      }
      true
    }
    CalcitTypeAnnotation::List(t_inner) => match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::List(a_inner) => bind_generic_vars(env, t_inner, a_inner, generics, bindings, current_ns),
      CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::homogeneous_tuple_item(slots)
        .is_none_or(|elem| bind_generic_vars(env, t_inner, elem, generics, bindings, current_ns)),
      _ => true,
    },
    CalcitTypeAnnotation::Set(t_inner) | CalcitTypeAnnotation::Ref(t_inner, _) | CalcitTypeAnnotation::Nullable(t_inner) => {
      let a_inner = match (unfolded_tmpl.as_ref(), unfolded_actual.as_ref()) {
        (CalcitTypeAnnotation::Set(_), CalcitTypeAnnotation::Set(a))
        | (CalcitTypeAnnotation::Ref(_, _), CalcitTypeAnnotation::Ref(a, _))
        | (CalcitTypeAnnotation::Nullable(_), CalcitTypeAnnotation::Nullable(a)) => Some(a),
        _ => None,
      };
      a_inner.is_none_or(|a| bind_generic_vars(env, t_inner, a, generics, bindings, current_ns))
    }
    CalcitTypeAnnotation::Variadic(t_inner) => bind_generic_vars(env, t_inner, actual, generics, bindings, current_ns),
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
    CalcitTypeAnnotation::AssocType(base, assoc, t_args) => {
      let resolved_base = base.substitute_type_vars(bindings);
      let projected = CalcitTypeAnnotation::project_associated_type_with_args(resolved_base, assoc.clone(), t_args.clone());
      if projected.as_ref() != unfolded_tmpl.as_ref() {
        return bind_generic_vars(env, &projected, actual, generics, bindings, current_ns);
      }
      if let CalcitTypeAnnotation::AssocType(a_base, a_assoc, a_args) = unfolded_actual.as_ref()
        && assoc == a_assoc
        && t_args.len() == a_args.len()
      {
        return bind_generic_vars(env, base, a_base, generics, bindings, current_ns)
          && t_args
            .iter()
            .zip(a_args.iter())
            .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns));
      }
      true
    }
    CalcitTypeAnnotation::Struct(_, t_args) | CalcitTypeAnnotation::Enum(_, t_args) | CalcitTypeAnnotation::TypeRef(_, t_args)
      if !t_args.is_empty() =>
    {
      let resolved_args = match unfolded_tmpl.as_ref() {
        CalcitTypeAnnotation::Struct(_, _) => env.resolve_struct(&unfolded_actual, current_ns).map(|(_, a)| a),
        CalcitTypeAnnotation::Enum(_, _) => env.resolve_enum(&unfolded_actual, current_ns).map(|(_, a)| a),
        _ => env
          .resolve_struct(&unfolded_actual, current_ns)
          .map(|(_, a)| a)
          .or_else(|| env.resolve_enum(&unfolded_actual, current_ns).map(|(_, a)| a)),
      };
      resolved_args.filter(|a_args| t_args.len() == a_args.len()).is_none_or(|a_args| {
        t_args
          .iter()
          .zip(a_args.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns))
      })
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
