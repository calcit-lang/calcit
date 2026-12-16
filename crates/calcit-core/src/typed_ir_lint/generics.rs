//! Polymorphic generic binding, `where`-bound checking, shortcut/nullable proof analysis,
//! enum slot substitution, and `BufList` element inference helpers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CalcitEnumDef, CalcitFnTypeAnnotation, CalcitGenericBound, CalcitProc, CalcitTypeAnnotation};
use crate::typed_ir::{TypedDefKind, TypedExpr, TypedExprKind, TypedFn, TypedLiteral, TypedMatchPattern};

use super::defs::{FnVerifyCtx, LocalScope, push_err};
use super::env::CoreLintEnv;
use super::methods::join_homogeneous_elements;
use super::subtype::{canonical_type_var_name, contains_dynamic_type, is_any_enum_type};
use super::{CoreLintError, CoreLintErrorKind};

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

fn subst_opt(ty: &Arc<CalcitTypeAnnotation>, subst: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>) -> Arc<CalcitTypeAnnotation> {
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
  stop_on_never: bool,
  on_leaf: &mut F,
) -> bool
where
  F: FnMut(&TypedExpr, &LocalScope) -> bool,
{
  if stop_on_never && matches!(subst_opt(&expr.ty, subst).as_ref(), CalcitTypeAnnotation::Never) {
    return true;
  }
  match &expr.kind {
    TypedExprKind::Do(items) => items
      .last()
      .is_some_and(|tail| visit_shortcut_tails(tail, subst, local_scope, stop_on_never, on_leaf)),
    TypedExprKind::Let { binding, init, body } => {
      let Some(tail) = body.last() else {
        return false;
      };
      let mut inner_scope = local_scope.clone();
      let bind_ty = subst_opt(&binding.ty, subst);
      let init_ty = subst_opt(&init.ty, subst);
      let refined = if contains_dynamic_type(&bind_ty) && !contains_dynamic_type(&init_ty) {
        init_ty
      } else {
        bind_ty
      };
      inner_scope.insert((binding.sym.clone(), binding.idx), refined);
      visit_shortcut_tails(tail, subst, &inner_scope, stop_on_never, on_leaf)
    }
    TypedExprKind::If {
      then_branch, else_branch, ..
    } => {
      visit_shortcut_tails(then_branch, subst, local_scope, stop_on_never, on_leaf)
        && visit_shortcut_tails(else_branch, subst, local_scope, stop_on_never, on_leaf)
    }
    TypedExprKind::Match { arms, .. } => {
      !arms.is_empty()
        && arms.iter().all(|arm| {
          let mut arm_scope = local_scope.clone();
          if let TypedMatchPattern::Variant { bindings, .. } = &arm.pattern {
            for b in bindings {
              arm_scope.insert((b.sym.clone(), b.idx), subst_opt(&b.ty, subst));
            }
          }
          visit_shortcut_tails(&arm.body, subst, &arm_scope, stop_on_never, on_leaf)
        })
    }
    _ => on_leaf(expr, local_scope),
  }
}

struct ResolvedShortcutReducer<'a> {
  tail: &'a TypedExpr,
  callee_ns: String,
  subst: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  fn_scope: LocalScope,
}

#[allow(clippy::too_many_arguments)]
fn resolve_shortcut_reducer<'a>(
  ctx: &FnVerifyCtx<'a, '_>,
  reducer_expr: &'a TypedExpr,
  poly_generics_override: Option<&[Arc<str>]>,
  extra_acc_ty: Option<&Arc<CalcitTypeAnnotation>>,
  init_ty: &Arc<CalcitTypeAnnotation>,
  elem_ty: &Arc<CalcitTypeAnnotation>,
  outer_scope: &LocalScope,
) -> Option<ResolvedShortcutReducer<'a>> {
  let (func, callee_ns, poly_generics, mut fn_scope): (&'a TypedFn, String, Vec<Arc<str>>, LocalScope) = match &reducer_expr.kind {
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
  fn_scope.insert(
    (func.params[0].sym.clone(), func.params[0].idx),
    subst_opt(&func.params[0].ty, &subst),
  );
  fn_scope.insert(
    (func.params[1].sym.clone(), func.params[1].idx),
    subst_opt(&func.params[1].ty, &subst),
  );
  Some(ResolvedShortcutReducer {
    tail,
    callee_ns,
    subst,
    fn_scope,
  })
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
  let Some(resolved) = resolve_shortcut_reducer(ctx, reducer_expr, Some(&cb_sig.generics), None, init_ty, elem_ty, outer_scope) else {
    return (cont_out, shortcut_out);
  };
  let unresolved: HashSet<String> = cb_sig
    .generics
    .iter()
    .map(|g| canonical_type_var_name(g).to_owned())
    .filter(|bare| !resolved.subst.contains_key(bare.as_str()) && !resolved.subst.contains_key(format!("'{bare}").as_str()))
    .collect();
  visit_shortcut_tails(resolved.tail, &resolved.subst, &resolved.fn_scope, false, &mut |leaf, scope| {
    if let TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnum,
      args,
    } = &leaf.kind
      && args.len() == 2
    {
      let pay_ty = resolve_local_or_subst(&args[1], &resolved.subst, scope);
      if !contains_dynamic_type(&pay_ty)
        && !matches!(pay_ty.as_ref(), CalcitTypeAnnotation::Never)
        && !mentions_any_type_var(&pay_ty, &unresolved)
      {
        match &args[0].kind {
          TypedExprKind::Literal(TypedLiteral::Bool(false)) => cont_out.push(pay_ty),
          TypedExprKind::Literal(TypedLiteral::Bool(true)) => shortcut_out.push(pay_ty),
          _ => {
            cont_out.push(pay_ty.clone());
            shortcut_out.push(pay_ty);
          }
        }
      }
    }
    true
  });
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
  if matches!(eff_cb.return_type.as_ref(), CalcitTypeAnnotation::Never) {
    return match &reducer_expr.kind {
      TypedExprKind::Lambda(f) => !f.is_async && f.rest_param.is_none() && f.params.len() == 2,
      TypedExprKind::GlobalRef { ns, def, .. } => ctx
        .env
        .defs
        .get(&(ns.clone(), def.clone()))
        .is_some_and(|d| matches!(&d.kind, TypedDefKind::Function(f) if !f.is_async && f.rest_param.is_none() && f.params.len() == 2)),
      _ => true,
    };
  }
  let Some(resolved) = resolve_shortcut_reducer(ctx, reducer_expr, None, Some(cont_acc_ty), init_ty, elem_ty, outer_scope) else {
    return false;
  };
  let check_ns = resolved.callee_ns.as_str();
  visit_shortcut_tails(resolved.tail, &resolved.subst, &resolved.fn_scope, true, &mut |leaf, scope| {
    let TypedExprKind::CallProc {
      proc: CalcitProc::NativeEnum,
      args,
    } = &leaf.kind
    else {
      return false;
    };
    if args.len() != 2 {
      return false;
    }
    let ctrl_ty = resolve_local_or_subst(&args[0], &resolved.subst, scope);
    let pay_ty = resolve_local_or_subst(&args[1], &resolved.subst, scope);
    if contains_dynamic_type(&pay_ty) || !ctx.env.is_subtype(&ctrl_ty, &CalcitTypeAnnotation::Bool, check_ns) {
      return false;
    }
    match &args[0].kind {
      TypedExprKind::Literal(TypedLiteral::Bool(true)) => ctx.env.is_subtype(&pay_ty, res_ty, check_ns),
      TypedExprKind::Literal(TypedLiteral::Bool(false)) => ctx.env.is_subtype(&pay_ty, cont_acc_ty, check_ns),
      _ => ctx.env.is_subtype(&pay_ty, cont_acc_ty, check_ns) && ctx.env.is_subtype(&pay_ty, res_ty, check_ns),
    }
  })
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
  let env = ctx.env;
  let current_ns = ctx.ns;
  let mut renaming: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let mut fresh_names: Vec<Arc<str>> = Vec::with_capacity(poly.generics.len());
  for g in poly.generics.iter() {
    let bare = canonical_type_var_name(g);
    let fresh: Arc<str> = Arc::from(format!("#cb{arg_slot}_{bare}"));
    insert_type_var_binding(&mut renaming, g, Arc::new(CalcitTypeAnnotation::TypeVar(fresh.clone())));
    fresh_names.push(fresh);
  }
  let fresh_sig = substitute_fn_sig_types(poly, &renaming, false);
  let fresh_args = &fresh_sig.arg_types;
  let fresh_rest = &fresh_sig.rest_type;
  let fresh_ret = &fresh_sig.return_type;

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
    && !bind_generic_vars(env, fresh_ret, &expected.return_type, &fresh_names, &mut bindings, current_ns)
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
    CalcitTypeAnnotation::Struct(_, t_args) => env
      .resolve_struct(&unfolded_actual, current_ns)
      .filter(|(_, a_args)| t_args.len() == a_args.len())
      .is_none_or(|(_, a_args)| {
        t_args
          .iter()
          .zip(a_args.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns))
      }),
    CalcitTypeAnnotation::Enum(_, t_args) => env
      .resolve_enum(&unfolded_actual, current_ns)
      .filter(|(_, a_args)| t_args.len() == a_args.len())
      .is_none_or(|(_, a_args)| {
        t_args
          .iter()
          .zip(a_args.iter())
          .all(|(t, a)| bind_generic_vars(env, t, a, generics, bindings, current_ns))
      }),
    CalcitTypeAnnotation::TypeRef(_, t_args) if !t_args.is_empty() => {
      let resolved_args = env
        .resolve_struct(&unfolded_actual, current_ns)
        .map(|(_, a)| a)
        .or_else(|| env.resolve_enum(&unfolded_actual, current_ns).map(|(_, a)| a));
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

pub(super) fn build_enum_type_var_subst(
  enum_def: &CalcitEnumDef,
  type_args: &[Arc<CalcitTypeAnnotation>],
) -> HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> {
  build_type_var_subst(enum_def.generics(), type_args)
}

pub(super) fn substitute_enum_slot_ty(
  slot_ty: &Arc<CalcitTypeAnnotation>,
  subst: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> Arc<CalcitTypeAnnotation> {
  subst_opt(slot_ty, subst)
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
    _ => expr.for_each_child(|child| collect_buflist_pushes_for_lint(ctx, child, target_sym, target_idx, scope, out)),
  }
}
