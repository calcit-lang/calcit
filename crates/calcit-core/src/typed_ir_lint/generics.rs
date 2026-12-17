//! Polymorphic generic binding and `where`-bound checking.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::{CalcitFnTypeAnnotation, CalcitGenericBound, CalcitTrait, CalcitTypeAnnotation as Ty};
use crate::typed_ir::{TypedExpr, TypedExprKind, TypedLiteral};

use super::defs::{LintCtx, Linter};
use super::env::CoreLintEnv;

pub(super) fn lookup_binding<'a>(map: &'a HashMap<Arc<str>, Arc<Ty>>, name: &str) -> Option<&'a Arc<Ty>> {
  let bare = Ty::canonical_type_var_name(name);
  map
    .get(bare)
    .or_else(|| map.get(name))
    .or_else(|| map.get(format!("'{bare}").as_str()))
}

pub(super) fn lookup_tv_bounds<'a>(map: &'a HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>, name: &str) -> Option<&'a Vec<Arc<CalcitTrait>>> {
  map.get(Ty::canonical_type_var_name(name)).or_else(|| map.get(name))
}

pub(super) fn insert_type_var_binding(map: &mut HashMap<Arc<str>, Arc<Ty>>, raw_name: &Arc<str>, ty: Arc<Ty>) {
  let bare = Ty::canonical_type_var_name(raw_name);
  map.insert(raw_name.clone(), ty.clone());
  map.insert(Arc::from(bare), ty.clone());
  map.insert(Arc::from(format!("'{bare}")), ty);
}

pub(super) fn build_type_var_subst(generics: &[Arc<str>], type_args: &[Arc<Ty>]) -> HashMap<Arc<str>, Arc<Ty>> {
  let mut subst = HashMap::new();
  generics
    .iter()
    .zip(type_args)
    .for_each(|(g, a)| insert_type_var_binding(&mut subst, g, a.clone()));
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
  !targets.is_empty() && ty.any_component(|n| matches!(n, Ty::TypeVar(v) if targets.contains(Ty::canonical_type_var_name(v))))
}

pub(super) fn where_bounds_satisfied(
  env: &CoreLintEnv<'_>,
  where_bounds: &[CalcitGenericBound],
  bindings: &HashMap<Arc<str>, Arc<Ty>>,
  ns: &str,
  tv_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
) -> bool {
  where_bounds.iter().all(|wb| {
    lookup_binding(bindings, &wb.name)
      .is_none_or(|b_ty| wb.traits.iter().all(|req| env.type_implements_trait(b_ty, req, ns, tv_bounds)))
  })
}

/// Freshen all declared generic parameters on `sig` with `prefix`, updating `generics` and `where_bounds`.
pub(super) fn freshen_fn_generics(
  sig: &CalcitFnTypeAnnotation,
  prefix: &str,
  indexed: bool,
  free_only: bool,
) -> (CalcitFnTypeAnnotation, Vec<Arc<str>>) {
  let mut raw_vars = Vec::new();
  for t in sig.arg_types.iter().chain([&sig.return_type]).chain(&sig.rest_type) {
    t.walk_components(&mut |n| {
      if let Ty::TypeVar(v) = n {
        raw_vars.push(v.clone());
      }
      true
    });
  }
  let mut ren = HashMap::new();
  let fresh_names: Vec<Arc<str>> = sig
    .generics
    .iter()
    .enumerate()
    .map(|(i, g)| {
      let bare = Ty::canonical_type_var_name(g);
      let fresh: Arc<str> = Arc::from(if indexed {
        format!("{prefix}{i}_{bare}")
      } else {
        format!("{prefix}{bare}")
      });
      let tv = Arc::new(Ty::TypeVar(fresh.clone()));
      insert_type_var_binding(&mut ren, g, tv.clone());
      raw_vars.iter().filter(|rv| Ty::canonical_type_var_name(rv) == bare).for_each(|rv| {
        ren.insert(rv.clone(), tv.clone());
      });
      fresh
    })
    .collect();
  let fresh_bounds = sig
    .where_bounds
    .iter()
    .map(|wb| {
      let mut cloned = wb.clone();
      if let Some(Ty::TypeVar(fg)) = ren.get(Ty::canonical_type_var_name(&wb.name)).map(Arc::as_ref) {
        cloned.name = fg.clone();
      }
      cloned
    })
    .collect();
  let mut out = substitute_fn_sig_types(sig, &ren, free_only);
  out.generics = Arc::new(fresh_names.clone());
  out.where_bounds = Arc::new(fresh_bounds);
  (out, fresh_names)
}

/// Instantiate a polymorphic callback `poly` against an expected parameter signature.
pub(super) fn instantiate_poly_fn_against(
  ctx: LintCtx<'_, '_>,
  poly: &CalcitFnTypeAnnotation,
  expected: &CalcitFnTypeAnnotation,
  unsolved: &HashSet<String>,
  arg_slot: usize,
  allow_unbound_cb_params: bool,
) -> Option<CalcitFnTypeAnnotation> {
  let (env, ns) = (ctx.env, ctx.ns);
  let (fresh_sig, fresh_names) = freshen_fn_generics(poly, &format!("#cb{arg_slot}_"), false, false);
  let can_bind = |t: &Ty| !mentions_any_type_var(t, unsolved) && (ctx.allow_decode_dyn || !t.contains_dynamic());
  let mut bindings = HashMap::new();
  for (idx, exp_p) in expected.arg_types.iter().enumerate() {
    if can_bind(exp_p) {
      let Some(tmpl) = fresh_sig.arg_types.get(idx).or(fresh_sig.rest_type.as_ref()) else {
        break;
      };
      if !bind_generic_vars(env, tmpl, exp_p, &fresh_names, &mut bindings, ns) {
        return None;
      }
    }
  }
  if can_bind(&expected.return_type)
    && !expected.return_type.is_any_enum_family()
    && !bind_generic_vars(env, &fresh_sig.return_type, &expected.return_type, &fresh_names, &mut bindings, ns)
  {
    return None;
  }
  let fresh_set: HashSet<String> = fresh_names.iter().map(|f| Ty::canonical_type_var_name(f).to_owned()).collect();
  let mut inst = substitute_fn_sig_types(&fresh_sig, &bindings, false);
  let unbound_p = !allow_unbound_cb_params
    && inst
      .arg_types
      .iter()
      .chain(&inst.rest_type)
      .any(|a| mentions_any_type_var(a, &fresh_set));
  if mentions_any_type_var(&inst.return_type, &fresh_set)
    || unbound_p
    || !where_bounds_satisfied(env, &fresh_sig.where_bounds, &bindings, ns, ctx.type_var_bounds)
  {
    return None;
  }
  inst.generics = Arc::new(vec![]);
  inst.where_bounds = Arc::new(vec![]);
  Some(inst)
}

impl Linter<'_, '_> {
  pub(super) fn check_where_bounds(&mut self, where_bounds: &[CalcitGenericBound], bindings: &HashMap<Arc<str>, Arc<Ty>>, label: &str) {
    for bound in where_bounds {
      let Some(b_ty) = lookup_binding(bindings, &bound.name) else {
        continue;
      };
      for req in bound.traits.iter() {
        if !self.env.type_implements_trait(b_ty, req, self.ns, self.type_var_bounds) {
          let (bb, bn, rn) = (b_ty.to_brief_string(), &bound.name, &req.name);
          self.trait_err(format!(
            "{label} type argument `{bb}` for `{bn}` does not satisfy `:where` bound `{rn}`"
          ));
        }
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
    (Ty::TypeVar(name), _)
      if generics
        .iter()
        .any(|g| Ty::canonical_type_var_name(g) == Ty::canonical_type_var_name(name)) =>
    {
      let bound = match lookup_binding(bindings, name) {
        Some(existing) if existing == actual => return true,
        Some(existing) => match env.join_types(existing, actual, ns) {
          Some(j) => j,
          None => return false,
        },
        None => actual.clone(),
      };
      insert_type_var_binding(bindings, name, bound);
      true
    }
    (Ty::List(t), Ty::List(a)) | (Ty::Set(t), Ty::Set(a)) | (Ty::Ref(t, _), Ty::Ref(a, _)) | (Ty::Nullable(t), Ty::Nullable(a)) => {
      bind_generic_vars(env, t, a, generics, bindings, ns)
    }
    (Ty::List(t), Ty::Tuple(slots)) => {
      Ty::homogeneous_tuple_item(slots).is_none_or(|e| bind_generic_vars(env, t, e, generics, bindings, ns))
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
    (Ty::Fn(ts), _) => env
      .resolve_to_fn(&u_act, ns)
      .filter(|a| ts.arg_types.len() == a.arg_types.len())
      .is_none_or(|a| {
        bind_slice(&ts.arg_types, &a.arg_types, bindings)
          && bind_generic_vars(env, &ts.return_type, &a.return_type, generics, bindings, ns)
      }),
    _ => true,
  }
}

pub(super) fn extract_non_negative_int_literal(expr: &TypedExpr) -> Option<usize> {
  match &expr.kind {
    TypedExprKind::Literal(TypedLiteral::Number(n)) if *n >= 0.0 && n.fract() == 0.0 => Some(*n as usize),
    _ => None,
  }
}
