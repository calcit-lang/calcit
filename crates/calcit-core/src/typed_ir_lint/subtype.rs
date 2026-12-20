//! Thin `CoreLintEnv` adapters delegating subtyping, type equivalence, lattice
//! joins, and trait implementation evidence to the authoritative type-relation
//! kernel in `crate::calcit::type_annotation::relations`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::calcit::type_annotation::{
  OpenPeerJoinOptions, StructuralJoinContext, StructuralJoinOutcome, SubtypeContext, TraitImplContext, is_subtype_with,
  join_nominal_family, join_open_peer_supertype, join_structural_with, type_implements_trait_with, types_equivalent_with,
};
use crate::calcit::{
  CalcitEnumDef, CalcitFnTypeAnnotation, CalcitGenericBound, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation as Ty,
};

use super::env::CoreLintEnv;
use super::generics::{bind_generic_vars, where_bounds_satisfied};

/// `CoreLintEnv`-scoped adapter for the shared static subtype kernel.
///
/// Intentional static-core policies enforced here:
/// - `reject_dynamic() -> true`: static core rejects `Dynamic` on both sides of
///   `is_subtype`. Open boundaries (`allow_decode_dyn`, JS FFI decode) are
///   handled explicitly by callers before invoking subtyping.
/// - `normalize_trait_def_to_bound() -> true`: `TraitDef(t)` normalizes to a
///   single-element `TraitSet` (`trait_bound`) so trait descriptors and trait
///   bounds unify in `resolve_trait`.
struct LintSubtypeCtx<'a, 'b> {
  env: &'b CoreLintEnv<'a>,
  ns: &'b str,
}

impl SubtypeContext for LintSubtypeCtx<'_, '_> {
  fn unfold(&self, ty: &Ty) -> Arc<Ty> {
    self.env.unfold_raw(ty, self.ns)
  }

  fn resolve_closed_union_members(&self, ty: &Ty) -> Option<(String, Vec<Arc<Ty>>)> {
    self.env.resolve_closed_union_members(ty, self.ns)
  }

  fn structural_type_identity_key(&self, ty: &Arc<Ty>) -> String {
    self.env.structural_type_identity_key(ty, self.ns)
  }

  fn resolve_struct(&self, ty: &Ty) -> Option<(Arc<CalcitStructDef>, Vec<Arc<Ty>>)> {
    self.env.resolve_struct(ty, self.ns)
  }

  fn resolve_enum(&self, ty: &Ty) -> Option<(Arc<CalcitEnumDef>, Vec<Arc<Ty>>)> {
    self.env.resolve_enum(ty, self.ns)
  }

  fn resolve_trait(&self, ty: &Ty) -> Option<Arc<CalcitTrait>> {
    self.env.resolve_trait(ty, self.ns)
  }

  fn resolve_to_fn(&self, ty: &Ty) -> Option<Arc<CalcitFnTypeAnnotation>> {
    self.env.resolve_to_fn(ty, self.ns)
  }

  fn bind_generic_vars(
    &self,
    template: &Ty,
    actual: &Arc<Ty>,
    generics: &[Arc<str>],
    bindings: &mut HashMap<Arc<str>, Arc<Ty>>,
  ) -> bool {
    bind_generic_vars(self.env, template, actual, generics, bindings, self.ns)
  }

  fn where_bounds_satisfied(
    &self,
    where_bounds: &[CalcitGenericBound],
    bindings: &HashMap<Arc<str>, Arc<Ty>>,
    skolem_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  ) -> bool {
    where_bounds_satisfied(self.env, where_bounds, bindings, self.ns, skolem_bounds)
  }

  fn reject_dynamic(&self) -> bool {
    true
  }

  fn normalize_trait_def_to_bound(&self) -> bool {
    true
  }
}

/// `CoreLintEnv`-scoped adapter for the shared trait-obligation checker.
struct LintTraitImplCtx<'a, 'b> {
  env: &'b CoreLintEnv<'a>,
  ns: &'b str,
}

impl TraitImplContext for LintTraitImplCtx<'_, '_> {
  fn unfold(&self, ty: &Ty) -> Arc<Ty> {
    self.env.unfold_raw(ty, self.ns)
  }

  fn hydrate_trait(&self, t: &Arc<CalcitTrait>) -> Arc<CalcitTrait> {
    self.env.hydrate_trait(t, self.ns)
  }

  fn resolve_closed_union_members(&self, ty: &Ty) -> Option<(String, Vec<Arc<Ty>>)> {
    self.env.resolve_closed_union_members(ty, self.ns)
  }

  fn resolve_trait(&self, ty: &Ty) -> Option<Arc<CalcitTrait>> {
    self.env.resolve_trait(ty, self.ns)
  }

  fn resolve_struct(&self, ty: &Ty) -> Option<(Arc<CalcitStructDef>, Vec<Arc<Ty>>)> {
    self.env.resolve_struct(ty, self.ns)
  }

  fn resolve_enum(&self, ty: &Ty) -> Option<(Arc<CalcitEnumDef>, Vec<Arc<Ty>>)> {
    self.env.resolve_enum(ty, self.ns)
  }

  fn program_has_impl_for_nominal(
    &self,
    expected_trait: &CalcitTrait,
    target_struct: Option<&Arc<CalcitStructDef>>,
    target_enum: Option<&Arc<CalcitEnumDef>>,
  ) -> bool {
    self.env.program_has_impl_for_nominal(expected_trait, target_struct, target_enum)
  }
}

impl<'a> CoreLintEnv<'a> {
  pub(super) fn is_subtype(&self, actual: &Ty, expected: &Ty, current_ns: &str) -> bool {
    let ctx = LintSubtypeCtx { env: self, ns: current_ns };
    is_subtype_with(&ctx, actual, expected, &mut HashSet::new())
  }

  pub(super) fn types_equivalent(&self, a: &Ty, b: &Ty, ns: &str) -> bool {
    let ctx = LintSubtypeCtx { env: self, ns };
    types_equivalent_with(&ctx, a, b)
  }

  /// Expected-type-guided join ($\tau_1 \sqcup_E \tau_2$) for branches (`if` / `match`).
  pub(super) fn join_types_with_expected(&self, expected: &Arc<Ty>, left: &Arc<Ty>, right: &Arc<Ty>, ns: &str) -> Option<Arc<Ty>> {
    if !expected.contains_dynamic()
      && self.resolve_closed_union_members(expected, ns).is_some()
      && self.is_subtype(left, expected, ns)
      && self.is_subtype(right, expected, ns)
    {
      return Some(expected.clone());
    }
    self.join_types(left, right, ns).or_else(|| {
      (!expected.contains_dynamic())
        .then(|| {
          self.join_structural(
            Some(&self.unfold_type_alias(expected, ns)),
            &self.unfold_type_alias(left, ns),
            &self.unfold_type_alias(right, ns),
            ns,
          )
        })
        .flatten()
    })
  }

  /// Least Upper Bound ($\tau_1 \sqcup \tau_2$) in the Typed Core subtyping lattice.
  pub(super) fn join_types(&self, left: &Arc<Ty>, right: &Arc<Ty>, ns: &str) -> Option<Arc<Ty>> {
    let (u_l, u_r) = (self.unfold_type_alias(left, ns), self.unfold_type_alias(right, ns));
    if matches!(u_l.as_ref(), Ty::Never) {
      return Some(right.clone());
    }
    if matches!(u_r.as_ref(), Ty::Never) {
      return Some(left.clone());
    }
    if u_l.contains_dynamic() || u_r.contains_dynamic() {
      return None;
    }
    if self.is_subtype(&u_l, &u_r, ns) {
      return Some(right.clone());
    }
    if self.is_subtype(&u_r, &u_l, ns) {
      return Some(left.clone());
    }
    if let Some(joined) = self.join_structural(None, &u_l, &u_r, ns) {
      return Some(joined);
    }
    join_open_peer_supertype(
      &u_l,
      &u_r,
      OpenPeerJoinOptions::default(),
      |t| self.resolve_struct(t, ns).is_some(),
      |t| self.resolve_enum(t, ns).is_some_and(|(e, _)| Ty::is_anonymous_enum_def(&e)),
      |t| self.resolve_to_fn(t, ns).is_some(),
    )
  }

  fn join_structural(&self, u_exp: Option<&Arc<Ty>>, u_l: &Arc<Ty>, u_r: &Arc<Ty>, ns: &str) -> Option<Arc<Ty>> {
    struct LintJoinCtx<'a, 'b> {
      env: &'b CoreLintEnv<'a>,
      ns: &'b str,
    }
    impl StructuralJoinContext for LintJoinCtx<'_, '_> {
      fn join_child(&self, exp: Option<&Arc<Ty>>, a: &Arc<Ty>, b: &Arc<Ty>) -> Option<Arc<Ty>> {
        exp.map_or_else(
          || self.env.join_types(a, b, self.ns),
          |e| self.env.join_types_with_expected(e, a, b, self.ns),
        )
      }
      fn join_nominal(&self, u_exp: Option<&Arc<Ty>>, u_l: &Arc<Ty>, u_r: &Arc<Ty>) -> StructuralJoinOutcome {
        let join_one = |e: Option<&Arc<Ty>>, a: &Arc<Ty>, b: &Arc<Ty>| self.join_child(e, a, b);
        match join_nominal_family(
          u_exp,
          u_l,
          u_r,
          |t| self.env.resolve_struct(t, self.ns),
          CalcitStructDef::same_identity,
          Ty::Struct,
          join_one,
        ) {
          StructuralJoinOutcome::NotApplicable => join_nominal_family(
            u_exp,
            u_l,
            u_r,
            |t| self.env.resolve_enum(t, self.ns),
            CalcitEnumDef::same_identity,
            Ty::Enum,
            join_one,
          ),
          outcome => outcome,
        }
      }
      /// Typed Core branch joins lift `Nullable(T)` paired with `U` to `Nullable(T ⊔ U)`.
      fn allow_asymmetric_nullable_join(&self) -> bool {
        true
      }
    }
    join_structural_with(&LintJoinCtx { env: self, ns }, u_exp, u_l, u_r).into_joined()
  }

  /// Check whether `ty` satisfies a trait obligation `expected_trait` using only `CoreLintEnv` and `CORE_STDLIB_INDEX`.
  pub(super) fn type_implements_trait(
    &self,
    ty: &Ty,
    expected_trait: &CalcitTrait,
    ns: &str,
    tv_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  ) -> bool {
    let ctx = LintTraitImplCtx { env: self, ns };
    type_implements_trait_with(&ctx, ty, expected_trait, tv_bounds)
  }

  pub(super) fn hydrate_trait(&self, t: &Arc<CalcitTrait>, ns: &str) -> Arc<CalcitTrait> {
    if !t.methods.is_empty() || !t.requires.is_empty() {
      return t.clone();
    }
    self
      .lookup_trait_by_name(t.definition_ref.as_deref().unwrap_or_else(|| t.name.ref_str()), ns)
      .unwrap_or_else(|| t.clone())
  }

  pub(super) fn impl_method_matches_nominal(
    &self,
    imp_ns: &str,
    recv_ty: &Ty,
    target_struct: Option<&Arc<CalcitStructDef>>,
    target_enum: Option<&Arc<CalcitEnumDef>>,
  ) -> bool {
    target_struct.is_some_and(|s| {
      self
        .resolve_struct(recv_ty, imp_ns)
        .is_some_and(|(rs, _)| CalcitStructDef::same_identity(&rs, s))
    }) || target_enum.is_some_and(|e| {
      self
        .resolve_enum(recv_ty, imp_ns)
        .is_some_and(|(re, _)| CalcitEnumDef::same_identity(&re, e))
    })
  }

  fn program_has_impl_for_nominal(
    &self,
    expected_trait: &CalcitTrait,
    target_struct: Option<&Arc<CalcitStructDef>>,
    target_enum: Option<&Arc<CalcitEnumDef>>,
  ) -> bool {
    self.impls.iter().any(|(imp_ns, imp)| {
      imp.origin.as_ref().is_some_and(|o| o.proves_trait(expected_trait))
        && imp.methods.iter().any(|(_, m)| {
          m.ty
            .resolve_to_fn()
            .and_then(|sig| sig.arg_types.first().cloned())
            .is_some_and(|r| self.impl_method_matches_nominal(imp_ns, &r, target_struct, target_enum))
        })
    })
  }
}
