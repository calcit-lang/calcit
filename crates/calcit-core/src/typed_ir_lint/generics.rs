//! Polymorphic generic binding and `where`-bound checking.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::type_annotation::{GenericBindContext, bind_generic_vars_with};
pub(super) use crate::calcit::type_annotation::{
  build_type_var_subst, insert_type_var_binding, lookup_type_var_binding as lookup_binding, lookup_type_var_bounds as lookup_tv_bounds,
  mentions_any_type_var,
};
use crate::calcit::{CalcitFnTypeAnnotation, CalcitGenericBound, CalcitTrait, CalcitTypeAnnotation as Ty};

use super::defs::{LintCtx, Linter};
use super::env::CoreLintEnv;

struct LintBindCtx<'a, 'b> {
  env: &'b CoreLintEnv<'a>,
  generics: &'b [Arc<str>],
  ns: &'b str,
}

impl GenericBindContext for LintBindCtx<'_, '_> {
  fn unfold_template(&self, ty: &Ty) -> Arc<Ty> {
    self.env.unfold_raw(ty, self.ns)
  }
  fn unfold_actual(&self, ty: &Arc<Ty>) -> Arc<Ty> {
    self.env.unfold_type_alias(ty, self.ns)
  }
  fn resolve_struct_args(&self, _raw_actual: &Arc<Ty>, unfolded_actual: &Arc<Ty>) -> Option<Vec<Arc<Ty>>> {
    self.env.resolve_struct(unfolded_actual, self.ns).map(|(_, a)| a)
  }
  fn resolve_enum_args(&self, _raw_actual: &Arc<Ty>, unfolded_actual: &Arc<Ty>) -> Option<Vec<Arc<Ty>>> {
    self.env.resolve_enum(unfolded_actual, self.ns).map(|(_, a)| a)
  }
  fn resolve_fn(&self, _raw_actual: &Arc<Ty>, unfolded_actual: &Arc<Ty>) -> Option<Arc<CalcitFnTypeAnnotation>> {
    self.env.resolve_to_fn(unfolded_actual, self.ns)
  }
  fn merge_binding(&self, existing: &Arc<Ty>, actual: &Arc<Ty>) -> Option<Arc<Ty>> {
    self.env.join_types(existing, actual, self.ns)
  }
  fn should_bind_var(&self, name: &str) -> bool {
    let bare = Ty::canonical_type_var_name(name);
    self.generics.iter().any(|g| Ty::canonical_type_var_name(g) == bare)
  }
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
  let (fresh_sig, fresh_names) = poly.freshen_generics(&format!("#cb{arg_slot}_"), false, false);
  let can_bind = |t: &Ty| !mentions_any_type_var(t, unsolved) && (ctx.allow_decode_dyn || !t.contains_dynamic());
  let mut bindings = HashMap::new();
  for (idx, exp_p) in expected.arg_types.iter().enumerate() {
    if can_bind(exp_p) {
      let Some(tmpl) = fresh_sig.expected_arg_type(idx) else {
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
  let mut inst = fresh_sig.substitute_types(&bindings, false);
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
  let ctx = LintBindCtx { env, generics, ns };
  bind_generic_vars_with(&ctx, template, actual, bindings)
}
