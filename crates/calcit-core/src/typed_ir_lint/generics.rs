//! Polymorphic generic binding and `where`-bound checking.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CalcitFnTypeAnnotation, CalcitGenericBound, CalcitTypeAnnotation as Ty};
use crate::typed_ir::{TypedExpr, TypedExprKind, TypedLiteral};

use super::CoreLintError;
use super::defs::FnVerifyCtx;
use super::env::CoreLintEnv;
use super::subtype::{canonical_type_var_name, contains_dynamic_type};

pub(super) fn insert_type_var_binding(map: &mut HashMap<Arc<str>, Arc<Ty>>, raw_name: &Arc<str>, ty: Arc<Ty>) {
  let bare = canonical_type_var_name(raw_name);
  map.insert(raw_name.clone(), ty.clone());
  map.insert(Arc::from(bare), ty.clone());
  map.insert(Arc::from(format!("'{bare}")), ty);
}

pub(super) fn build_type_var_subst(generics: &[Arc<str>], type_args: &[Arc<Ty>]) -> HashMap<Arc<str>, Arc<Ty>> {
  let mut subst = HashMap::new();
  for (g, arg) in generics.iter().zip(type_args) {
    insert_type_var_binding(&mut subst, g, arg.clone());
  }
  subst
}

pub(super) fn substitute_fn_sig_types(
  sig: &CalcitFnTypeAnnotation,
  subst: &HashMap<Arc<str>, Arc<Ty>>,
  free_only: bool,
) -> CalcitFnTypeAnnotation {
  let apply = |t: &Arc<Ty>| {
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

pub(super) fn subst_opt(ty: &Arc<Ty>, subst: &HashMap<Arc<str>, Arc<Ty>>) -> Arc<Ty> {
  if subst.is_empty() {
    ty.clone()
  } else {
    ty.substitute_type_vars(subst)
  }
}

pub(super) fn mentions_any_type_var(ty: &Ty, targets: &HashSet<String>) -> bool {
  !targets.is_empty() && ty.any_component(|n| matches!(n, Ty::TypeVar(v) if targets.contains(canonical_type_var_name(v))))
}

/// Freshen all declared generic parameters on `sig` with `prefix`, updating `generics` and `where_bounds`.
pub(super) fn freshen_fn_generics(
  sig: &CalcitFnTypeAnnotation,
  prefix: &str,
  indexed: bool,
  free_only: bool,
) -> (CalcitFnTypeAnnotation, Vec<Arc<str>>) {
  let mut raw_vars = Vec::new();
  for t in sig
    .arg_types
    .iter()
    .chain(std::iter::once(&sig.return_type))
    .chain(sig.rest_type.iter())
  {
    t.walk_components(&mut |n| {
      if let Ty::TypeVar(v) = n {
        raw_vars.push(v.clone());
      }
      true
    });
  }
  let mut renaming = HashMap::new();
  let fresh_names: Vec<Arc<str>> = sig
    .generics
    .iter()
    .enumerate()
    .map(|(i, g)| {
      let bare = canonical_type_var_name(g);
      let fresh: Arc<str> = if indexed {
        Arc::from(format!("{prefix}{i}_{bare}"))
      } else {
        Arc::from(format!("{prefix}{bare}"))
      };
      let fresh_tv = Arc::new(Ty::TypeVar(fresh.clone()));
      insert_type_var_binding(&mut renaming, g, fresh_tv.clone());
      for rv in &raw_vars {
        if canonical_type_var_name(rv) == bare {
          renaming.insert(rv.clone(), fresh_tv.clone());
        }
      }
      fresh
    })
    .collect();
  let fresh_bounds = sig
    .where_bounds
    .iter()
    .map(|wb| {
      let mut cloned = wb.clone();
      if let Some(Ty::TypeVar(fg)) = renaming.get(canonical_type_var_name(&wb.name)).map(Arc::as_ref) {
        cloned.name = fg.clone();
      }
      cloned
    })
    .collect();
  let mut out = substitute_fn_sig_types(sig, &renaming, free_only);
  out.generics = Arc::new(fresh_names.clone());
  out.where_bounds = Arc::new(fresh_bounds);
  (out, fresh_names)
}

/// Instantiate a polymorphic callback `poly` against an expected parameter signature.
pub(super) fn instantiate_poly_fn_against(
  ctx: &FnVerifyCtx<'_, '_>,
  poly: &CalcitFnTypeAnnotation,
  expected: &CalcitFnTypeAnnotation,
  unsolved_callee_generics: &HashSet<String>,
  arg_slot: usize,
  allow_unbound_cb_params: bool,
) -> Option<CalcitFnTypeAnnotation> {
  let (env, ns) = (ctx.env, ctx.ns);
  let (fresh_sig, fresh_names) = freshen_fn_generics(poly, &format!("#cb{arg_slot}_"), false, false);

  let mut bindings = HashMap::new();
  for (idx, exp_p) in expected.arg_types.iter().enumerate() {
    if mentions_any_type_var(exp_p, unsolved_callee_generics) || (!ctx.allow_decode_dyn && contains_dynamic_type(exp_p)) {
      continue;
    }
    let Some(tmpl) = fresh_sig.arg_types.get(idx).or(fresh_sig.rest_type.as_ref()) else {
      break;
    };
    if !bind_generic_vars(env, tmpl, exp_p, &fresh_names, &mut bindings, ns) {
      return None;
    }
  }
  if !mentions_any_type_var(&expected.return_type, unsolved_callee_generics)
    && (ctx.allow_decode_dyn || !contains_dynamic_type(&expected.return_type))
    && !expected.return_type.is_any_enum_family()
    && !bind_generic_vars(env, &fresh_sig.return_type, &expected.return_type, &fresh_names, &mut bindings, ns)
  {
    return None;
  }
  let fresh_set: HashSet<String> = fresh_names.iter().map(|f| canonical_type_var_name(f).to_owned()).collect();
  let mut inst = substitute_fn_sig_types(&fresh_sig, &bindings, false);
  if mentions_any_type_var(&inst.return_type, &fresh_set)
    || (!allow_unbound_cb_params
      && inst
        .arg_types
        .iter()
        .chain(inst.rest_type.iter())
        .any(|a| mentions_any_type_var(a, &fresh_set)))
  {
    return None;
  }
  for wb in poly.where_bounds.iter() {
    let key = format!("#cb{arg_slot}_{}", canonical_type_var_name(&wb.name));
    if let Some(b_ty) = bindings.get(key.as_str())
      && !wb
        .traits
        .iter()
        .all(|req| env.type_implements_trait(b_ty, req, ns, &ctx.type_var_bounds))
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
  bindings: &HashMap<Arc<str>, Arc<Ty>>,
  label: &str,
  errors: &mut Vec<CoreLintError>,
) {
  for bound in where_bounds {
    let Some(b_ty) = bindings
      .get(canonical_type_var_name(&bound.name))
      .or_else(|| bindings.get(&bound.name))
    else {
      continue;
    };
    for req in bound.traits.iter() {
      if !ctx.env.type_implements_trait(b_ty, req, ctx.ns, &ctx.type_var_bounds) {
        let (bb, bn, rn) = (b_ty.to_brief_string(), &bound.name, &req.name);
        ctx.trait_err(
          errors,
          format!("{label} type argument `{bb}` for `{bn}` does not satisfy `:where` bound `{rn}`"),
        );
      }
    }
  }
}

/// Match `template` against `actual` to bind declared generic variables in `generics`.
pub(super) fn bind_generic_vars(
  env: &CoreLintEnv<'_>,
  template: &Ty,
  actual: &Arc<Ty>,
  generics: &[Arc<str>],
  bindings: &mut HashMap<Arc<str>, Arc<Ty>>,
  ns: &str,
) -> bool {
  let (u_tmpl, u_act) = (env.unfold_raw(template, ns), env.unfold_type_alias(actual, ns));
  let bind_slice = |ts: &[Arc<Ty>], acts: &[Arc<Ty>], b: &mut HashMap<_, _>| {
    ts.len() == acts.len() && ts.iter().zip(acts).all(|(t, a)| bind_generic_vars(env, t, a, generics, b, ns))
  };
  match (u_tmpl.as_ref(), u_act.as_ref()) {
    (Ty::TypeVar(name), _) if generics.iter().any(|g| canonical_type_var_name(g) == canonical_type_var_name(name)) => {
      let bare = canonical_type_var_name(name);
      if let Some(existing) = bindings.get(bare).or_else(|| bindings.get(format!("'{bare}").as_str())) {
        if existing == actual {
          return true;
        }
        let Some(joined) = env.join_types(existing, actual, ns) else {
          return false;
        };
        insert_type_var_binding(bindings, name, joined);
      } else {
        insert_type_var_binding(bindings, name, actual.clone());
      }
      true
    }
    (Ty::List(t), Ty::List(a)) | (Ty::Set(t), Ty::Set(a)) | (Ty::Ref(t, _), Ty::Ref(a, _)) | (Ty::Nullable(t), Ty::Nullable(a)) => {
      bind_generic_vars(env, t, a, generics, bindings, ns)
    }
    (Ty::List(t), Ty::Tuple(slots)) => {
      Ty::homogeneous_tuple_item(slots).is_none_or(|elem| bind_generic_vars(env, t, elem, generics, bindings, ns))
    }
    (Ty::Variadic(t), _) => bind_generic_vars(env, t, actual, generics, bindings, ns),
    (Ty::Map(tk, tv), Ty::Map(ak, av)) => {
      bind_generic_vars(env, tk, ak, generics, bindings, ns) && bind_generic_vars(env, tv, av, generics, bindings, ns)
    }
    (Ty::Tuple(ts), Ty::Tuple(acts)) if ts.len() == acts.len() => bind_slice(ts, acts, bindings),
    (Ty::AssocType(base, assoc, t_args), _) => {
      let proj = Ty::project_associated_type_with_args(base.substitute_type_vars(bindings), assoc.clone(), t_args.clone());
      if proj.as_ref() != u_tmpl.as_ref() {
        return bind_generic_vars(env, &proj, actual, generics, bindings, ns);
      }
      if let Ty::AssocType(ab, aa, a_args) = u_act.as_ref()
        && assoc == aa
        && t_args.len() == a_args.len()
      {
        return bind_generic_vars(env, base, ab, generics, bindings, ns) && bind_slice(t_args, a_args, bindings);
      }
      true
    }
    (Ty::Struct(_, t_args) | Ty::Enum(_, t_args) | Ty::TypeRef(_, t_args), _) if !t_args.is_empty() => {
      let a_args = match u_tmpl.as_ref() {
        Ty::Struct(_, _) => env.resolve_struct(&u_act, ns).map(|(_, a)| a),
        Ty::Enum(_, _) => env.resolve_enum(&u_act, ns).map(|(_, a)| a),
        _ => env
          .resolve_struct(&u_act, ns)
          .map(|(_, a)| a)
          .or_else(|| env.resolve_enum(&u_act, ns).map(|(_, a)| a)),
      };
      a_args
        .filter(|a| t_args.len() == a.len())
        .is_none_or(|a| bind_slice(t_args, &a, bindings))
    }
    (Ty::Fn(t_sig), _) => {
      if let Some(a_sig) = env.resolve_to_fn(&u_act, ns)
        && t_sig.arg_types.len() == a_sig.arg_types.len()
      {
        return bind_slice(&t_sig.arg_types, &a_sig.arg_types, bindings)
          && bind_generic_vars(env, &t_sig.return_type, &a_sig.return_type, generics, bindings, ns);
      }
      true
    }
    _ => true,
  }
}

pub(super) fn extract_non_negative_int_literal(expr: &TypedExpr) -> Option<usize> {
  match &expr.kind {
    TypedExprKind::Literal(TypedLiteral::Number(n)) if *n >= 0.0 && n.fract() == 0.0 => Some(*n as usize),
    _ => None,
  }
}
