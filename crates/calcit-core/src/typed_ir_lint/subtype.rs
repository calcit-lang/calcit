//! Subtyping, type equivalence, join lattice, trait implementation evidence,
//! and nominal/trait identity helpers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  CalcitEnumDef, CalcitFnTypeAnnotation, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation as Ty, FnOpenReason, OpenTypeFamily,
  SchemaKind,
};
use crate::typed_ir::TypedFn;

use super::env::CoreLintEnv;
use super::generics::{
  bind_generic_vars, build_type_var_subst, insert_type_var_binding, lookup_binding, subst_opt, substitute_fn_sig_types,
  where_bounds_satisfied,
};
use super::stdlib::CORE_STDLIB_INDEX;

impl<'a> CoreLintEnv<'a> {
  pub(super) fn is_subtype(&self, actual: &Ty, expected: &Ty, current_ns: &str) -> bool {
    self.is_subtype_with_assumptions(actual, expected, current_ns, &mut HashSet::new())
  }

  pub(super) fn is_subtype_with_assumptions(
    &self,
    raw_actual: &Ty,
    raw_expected: &Ty,
    ns: &str,
    assumed: &mut HashSet<(String, String)>,
  ) -> bool {
    let norm = |ty: &Ty| {
      let u = self.unfold_raw(ty, ns);
      match u.as_ref() {
        Ty::TraitDef(t) => Arc::new(Ty::trait_bound(t.clone())),
        _ => u,
      }
    };
    let (u_actual, u_expected) = (norm(raw_actual), norm(raw_expected));
    let (actual, expected) = (u_actual.as_ref(), u_expected.as_ref());

    if matches!(actual, Ty::Never) || actual == expected {
      return true;
    }
    if matches!(expected, Ty::Never) {
      return false;
    }
    let proj = |ty: &Ty| match ty {
      Ty::AssocType(b, a, args) => {
        Some(Ty::project_associated_type_with_args(b.clone(), a.clone(), args.clone())).filter(|p| p.as_ref() != ty)
      }
      _ => None,
    };
    let (pa, pe) = (proj(actual), proj(expected));
    if pa.is_some() || pe.is_some() {
      return self.is_subtype_with_assumptions(pa.as_deref().unwrap_or(actual), pe.as_deref().unwrap_or(expected), ns, assumed);
    }
    if matches!(actual, Ty::Dynamic) || matches!(expected, Ty::Dynamic) {
      return false;
    }
    if matches!((actual, expected), (Ty::Union(u), Ty::OpenFamily(OpenTypeFamily::UnionDef)) if u.name.ref_str() != "BranchJoin") {
      return true;
    }

    // Closed union subtyping (`defunion` and `try` `BranchJoin`) with coinductive cycle assumptions.
    match (
      self.resolve_closed_union_members(actual, ns),
      self.resolve_closed_union_members(expected, ns),
    ) {
      (Some((u1_key, u1_members)), maybe_u2) => {
        let rhs_key = match maybe_u2 {
          Some((u2_key, _)) if u1_key == u2_key && !u1_key.starts_with("BranchJoin:") => return true,
          Some((u2_key, _)) => u2_key,
          None => format!("ty:{}", self.structural_type_identity_key(&u_expected, ns)),
        };
        let pair = (u1_key, rhs_key);
        if !assumed.insert(pair.clone()) {
          return true;
        }
        let ok = !u1_members.is_empty()
          && u1_members
            .iter()
            .all(|m| self.is_subtype_with_assumptions(m, expected, ns, assumed));
        assumed.remove(&pair);
        return ok;
      }
      (None, Some((_, u2_members))) => return u2_members.iter().any(|m| self.is_subtype_with_assumptions(actual, m, ns, assumed)),
      (None, None) => {}
    }

    // Closed family headers (`AnyStruct`, `AnyEnum`, `AnyFn`).
    if (expected.is_any_struct_family() && (actual.is_any_struct_family() || self.resolve_struct(actual, ns).is_some()))
      || (expected.is_any_enum_family() && (actual.is_any_enum_family() || self.resolve_enum(actual, ns).is_some()))
      || (expected.is_any_fn_family() && (actual.is_any_fn_family() || self.resolve_to_fn(actual, ns).is_some()))
    {
      return true;
    }
    if let Ty::Enum(exp_def, exp_args) = expected
      && exp_args.is_empty()
      && Ty::is_anonymous_enum_def(exp_def)
      && !exp_def.variants().is_empty()
      && let Some((act_def, act_args)) = self.resolve_enum(actual, ns)
      && !Ty::is_anonymous_enum_def(&act_def)
    {
      let act_subst = build_type_var_subst(act_def.generics(), &act_args);
      let ok = exp_def.variants().iter().all(|ev| {
        act_def.find_variant_by_name(ev.tag.ref_str()).is_some_and(|av| {
          ev.payload_types().len() == av.payload_types().len()
            && ev
              .payload_types()
              .iter()
              .zip(av.payload_types())
              .all(|(ep, ap)| self.is_subtype_with_assumptions(&subst_opt(ap, &act_subst), ep, ns, assumed))
        })
      });
      if ok {
        return true;
      }
    }

    let sub = |a: &Ty, b: &Ty, ass: &mut HashSet<(String, String)>| self.is_subtype_with_assumptions(a, b, ns, ass);
    let sub_slice = |a1: &[Arc<Ty>], a2: &[Arc<Ty>], ass: &mut HashSet<(String, String)>| {
      a1.len() == a2.len() && a1.iter().zip(a2).all(|(x, y)| sub(x, y, ass))
    };
    let nom_ok = |no_gen: bool, a1: &[Arc<Ty>], a2: &[Arc<Ty>], ass: &mut HashSet<(String, String)>| {
      if no_gen {
        a1.is_empty() && a2.is_empty()
      } else {
        sub_slice(a1, a2, ass)
      }
    };

    if let (Some((s1, a1)), Some((s2, a2))) = (self.resolve_struct(actual, ns), self.resolve_struct(expected, ns)) {
      return same_struct_identity(&s1, &s2) && nom_ok(s1.generics.is_empty() && s2.generics.is_empty(), &a1, &a2, assumed);
    }
    if let (Some((e1, a1)), Some((e2, a2))) = (self.resolve_enum(actual, ns), self.resolve_enum(expected, ns)) {
      return same_enum_identity(&e1, &e2) && nom_ok(e1.generics().is_empty() && e2.generics().is_empty(), &a1, &a2, assumed);
    }
    if let (Some(t1), Some(t2)) = (self.resolve_trait(actual, ns), self.resolve_trait(expected, ns))
      && matches!(actual, Ty::DynTrait(_)) == matches!(expected, Ty::DynTrait(_))
    {
      return trait_proves_trait(&t1, &t2);
    }
    if let Some(result) = actual.leaf_subtype_relation(expected) {
      return result;
    }

    match (actual, expected) {
      (Ty::AssocType(ab, aa, a_args), Ty::AssocType(eb, ea, e_args)) => {
        aa == ea && sub(ab, eb, assumed) && sub_slice(a_args, e_args, assumed)
      }
      (Ty::List(a), Ty::List(b))
      | (Ty::Set(a), Ty::Set(b))
      | (Ty::Variadic(a), Ty::Variadic(b))
      | (Ty::Nullable(a), Ty::Nullable(b)) => sub(a, b, assumed),
      (Ty::Map(k1, v1), Ty::Map(k2, v2)) => sub(k1, k2, assumed) && sub(v1, v2, assumed),
      (Ty::Tuple(i1), Ty::Tuple(i2)) => sub_slice(i1, i2, assumed),
      (Ty::Tuple(items), Ty::List(elem)) => items.iter().all(|i| sub(i, elem, assumed)),
      (Ty::Ref(a, _), Ty::Ref(b, _)) => sub(a, b, assumed) && sub(b, a, assumed),
      (Ty::StructDef(s1), Ty::StructDef(s2)) => same_struct_identity(s1, s2),
      (Ty::EnumDef(e1), Ty::EnumDef(e2)) => same_enum_identity(e1, e2),
      (Ty::Tag, Ty::OpenFamily(OpenTypeFamily::UnionDef)) => true,
      (Ty::Tag, Ty::Union(u)) => u.name.ref_str() != "BranchJoin",
      (Ty::Fn(f1), Ty::Fn(f2)) => self.fn_is_subtype(f1, f2, ns, assumed),
      (Ty::TypeVar(v1), Ty::TypeVar(v2)) => Ty::canonical_type_var_name(v1) == Ty::canonical_type_var_name(v2),
      (Ty::TypeRef(n1, a1), Ty::TypeRef(n2, a2)) => Ty::type_ref_names_match_symmetric(n1, n2) && sub_slice(a1, a2, assumed),
      (_, Ty::Nullable(b)) => sub(actual, b, assumed),
      _ => false,
    }
  }

  pub(super) fn fn_is_subtype(
    &self,
    f1: &CalcitFnTypeAnnotation,
    f2: &CalcitFnTypeAnnotation,
    ns: &str,
    assumed: &mut HashSet<(String, String)>,
  ) -> bool {
    if !f1.cases.is_empty() {
      return if !f2.cases.is_empty() {
        f2.cases
          .iter()
          .all(|c2| f1.cases.iter().any(|c1| self.fn_is_subtype(c1, c2, ns, assumed)))
      } else {
        f1.cases.iter().any(|c1| self.fn_is_subtype(c1, f2, ns, assumed))
      };
    }

    let strip = |sig: &CalcitFnTypeAnnotation, sub: &HashMap<Arc<str>, Arc<Ty>>| {
      let mut out = substitute_fn_sig_types(sig, sub, false);
      out.generics = Arc::new(vec![]);
      out.where_bounds = Arc::new(vec![]);
      out
    };

    // Unified System-F subtyping: skolemize `f2`'s generics (recording its where-bounds),
    // then instantiate `f1`'s generics against the skolemized `f2` and verify `f1`'s where-bounds.
    if !f1.generics.is_empty() || !f2.generics.is_empty() {
      static NEXT_SKOLEM_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
      let mut skolem_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>> = HashMap::new();
      let f2_mono = if !f2.generics.is_empty() {
        let mut sub2 = HashMap::new();
        for g2 in f2.generics.iter() {
          let id = NEXT_SKOLEM_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
          insert_type_var_binding(&mut sub2, g2, Arc::new(Ty::TypeVar(Arc::from(format!("#skolem_{id}")))));
        }
        for wb in f2.where_bounds.iter() {
          if let Some(Ty::TypeVar(sk)) = lookup_binding(&sub2, &wb.name).map(Arc::as_ref) {
            skolem_bounds.entry(sk.clone()).or_default().extend(wb.traits.iter().cloned());
          }
        }
        Some(strip(f2, &sub2))
      } else {
        None
      };
      let f2_ref = f2_mono.as_ref().unwrap_or(f2);
      if f1.generics.is_empty() {
        return self.fn_is_subtype(f1, f2_ref, ns, assumed);
      }
      if f1.where_bounds.iter().any(|wb| {
        let canon = Ty::canonical_type_var_name(&wb.name);
        !f1.generics.iter().any(|g| Ty::canonical_type_var_name(g) == canon)
      }) {
        return false;
      }
      let generics = f1.generics.as_slice();
      let mut bindings = HashMap::new();
      for (idx, exp_p) in f2_ref.arg_types.iter().enumerate() {
        if let Some(act_tmpl) = f1.arg_types.get(idx).or(f1.rest_type.as_ref())
          && !bind_generic_vars(self, act_tmpl, exp_p, generics, &mut bindings, ns)
        {
          return false;
        }
      }
      if let (Some(r1), Some(r2)) = (&f1.rest_type, &f2_ref.rest_type)
        && !bind_generic_vars(self, r1, r2, generics, &mut bindings, ns)
      {
        return false;
      }
      let _ = bind_generic_vars(self, &f1.return_type, &f2_ref.return_type, generics, &mut bindings, ns);
      for g in generics {
        if lookup_binding(&bindings, g).is_none() {
          insert_type_var_binding(&mut bindings, g, Arc::new(Ty::Never));
        }
      }
      if !where_bounds_satisfied(self, &f1.where_bounds, &bindings, ns, &skolem_bounds) {
        return false;
      }
      return self.fn_is_subtype(&strip(f1, &bindings), f2_ref, ns, assumed);
    }

    let (a_ar, e_ar) = (f1.call_arity(), f2.call_arity());
    if a_ar.min > e_ar.min || a_ar.max.is_some_and(|a| e_ar.max.is_none_or(|e| e > a)) {
      return false;
    }
    for idx in 0..f1.arg_types.len().max(f2.arg_types.len()) {
      let Some(expected) = f2.arg_types.get(idx).or(f2.rest_type.as_ref()) else {
        continue;
      };
      let Some(actual) = f1.arg_types.get(idx).or(f1.rest_type.as_ref()) else {
        return false;
      };
      if !self.is_subtype_with_assumptions(expected, actual, ns, assumed) {
        return false;
      }
    }
    f1.rest_type
      .as_ref()
      .zip(f2.rest_type.as_ref())
      .is_none_or(|(r1, r2)| self.is_subtype_with_assumptions(r2, r1, ns, assumed))
      && self.is_subtype_with_assumptions(&f1.return_type, &f2.return_type, ns, assumed)
  }

  pub(super) fn types_equivalent(&self, a: &Ty, b: &Ty, ns: &str) -> bool {
    self.is_subtype(a, b, ns) && self.is_subtype(b, a, ns)
  }

  /// Expected-type-guided join ($\tau_1 \sqcup_E \tau_2$) for branches (`if` / `match`).
  pub(super) fn join_types_with_expected(&self, expected: &Arc<Ty>, left: &Arc<Ty>, right: &Arc<Ty>, ns: &str) -> Option<Arc<Ty>> {
    if !contains_dynamic_type(expected)
      && self.resolve_closed_union_members(expected, ns).is_some()
      && self.is_subtype(left, expected, ns)
      && self.is_subtype(right, expected, ns)
    {
      return Some(expected.clone());
    }
    if let Some(joined) = self.join_types(left, right, ns) {
      return Some(joined);
    }
    (!contains_dynamic_type(expected))
      .then(|| {
        self.join_structural(
          Some(&self.unfold_type_alias(expected, ns)),
          &self.unfold_type_alias(left, ns),
          &self.unfold_type_alias(right, ns),
          ns,
        )
      })
      .flatten()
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
    if contains_dynamic_type(&u_l) || contains_dynamic_type(&u_r) {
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
    if (u_l.is_any_struct_family() && (u_r.is_any_struct_family() || self.resolve_struct(&u_r, ns).is_some()))
      || (u_r.is_any_struct_family() && self.resolve_struct(&u_l, ns).is_some())
    {
      return Some(Arc::new(Ty::OpenFamily(OpenTypeFamily::Struct)));
    }
    if let (Some((e1, _)), Some((e2, _))) = (self.resolve_enum(&u_l, ns), self.resolve_enum(&u_r, ns))
      && Ty::is_anonymous_enum_def(&e1)
      && Ty::is_anonymous_enum_def(&e2)
    {
      return Some(Arc::new(Ty::enum_type(crate::calcit::internal_anonymous_enum_def())));
    }
    if (u_l.is_any_fn_family() && (u_r.is_any_fn_family() || self.resolve_to_fn(&u_r, ns).is_some()))
      || (u_r.is_any_fn_family() && self.resolve_to_fn(&u_l, ns).is_some())
    {
      return Some(Arc::new(Ty::DynFn));
    }
    match (u_l.as_ref(), u_r.as_ref()) {
      (Ty::EnumDef(_), Ty::EnumDef(_)) => Some(Arc::new(Ty::OpenFamily(OpenTypeFamily::EnumDef))),
      (Ty::StructDef(_), Ty::StructDef(_)) => Some(Arc::new(Ty::OpenFamily(OpenTypeFamily::StructDef))),
      (Ty::Nil, other) | (other, Ty::Nil) => Some(Ty::lift_with_nil(&Arc::new(other.clone()))),
      _ => None,
    }
  }

  fn join_structural(&self, u_exp: Option<&Arc<Ty>>, u_l: &Arc<Ty>, u_r: &Arc<Ty>, ns: &str) -> Option<Arc<Ty>> {
    let join_one = |exp: Option<&Arc<Ty>>, a: &Arc<Ty>, b: &Arc<Ty>| {
      exp.map_or_else(|| self.join_types(a, b, ns), |e| self.join_types_with_expected(e, a, b, ns))
    };
    let join_list = |exp: Option<&[Arc<Ty>]>, a1: &[Arc<Ty>], a2: &[Arc<Ty>]| {
      (a1.len() == a2.len() && exp.is_none_or(|e| e.len() == a1.len())).then(|| {
        a1.iter()
          .zip(a2)
          .enumerate()
          .map(|(i, (x, y))| join_one(exp.map(|e| &e[i]), x, y))
          .collect::<Option<Vec<_>>>()
          .map(Arc::new)
      })?
    };

    if let (Some((s1, a1)), Some((s2, a2))) = (self.resolve_struct(u_l, ns), self.resolve_struct(u_r, ns))
      && same_struct_identity(&s1, &s2)
    {
      let exp_args = match u_exp {
        Some(exp) => Some(self.resolve_struct(exp, ns).filter(|(se, _)| same_struct_identity(se, &s1))?.1),
        None => None,
      };
      if let Some(args) = join_list(exp_args.as_deref(), &a1, &a2) {
        return Some(Arc::new(Ty::Struct(s1, args)));
      }
    }
    if let (Some((e1, a1)), Some((e2, a2))) = (self.resolve_enum(u_l, ns), self.resolve_enum(u_r, ns))
      && same_enum_identity(&e1, &e2)
    {
      let exp_args = match u_exp {
        Some(exp) => Some(self.resolve_enum(exp, ns).filter(|(ee, _)| same_enum_identity(ee, &e1))?.1),
        None => None,
      };
      if let Some(args) = join_list(exp_args.as_deref(), &a1, &a2) {
        return Some(Arc::new(Ty::Enum(e1, args)));
      }
    }

    match (u_l.as_ref(), u_r.as_ref(), u_exp.map(Arc::as_ref)) {
      (Ty::List(a), Ty::List(b), None) => Some(Arc::new(Ty::List(join_one(None, a, b)?))),
      (Ty::List(a), Ty::List(b), Some(Ty::List(e))) => Some(Arc::new(Ty::List(join_one(Some(e), a, b)?))),
      (Ty::Set(a), Ty::Set(b), None) => Some(Arc::new(Ty::Set(join_one(None, a, b)?))),
      (Ty::Set(a), Ty::Set(b), Some(Ty::Set(e))) => Some(Arc::new(Ty::Set(join_one(Some(e), a, b)?))),
      (Ty::Map(k1, v1), Ty::Map(k2, v2), None) => Some(Arc::new(Ty::Map(join_one(None, k1, k2)?, join_one(None, v1, v2)?))),
      (Ty::Map(k1, v1), Ty::Map(k2, v2), Some(Ty::Map(ke, ve))) => {
        Some(Arc::new(Ty::Map(join_one(Some(ke), k1, k2)?, join_one(Some(ve), v1, v2)?)))
      }
      (Ty::Tuple(t1), Ty::Tuple(t2), None) => Some(Arc::new(Ty::Tuple(join_list(None, t1, t2)?))),
      (Ty::Tuple(t1), Ty::Tuple(t2), Some(Ty::Tuple(te))) => Some(Arc::new(Ty::Tuple(join_list(Some(te), t1, t2)?))),
      (Ty::Nullable(a), Ty::Nullable(b), None) => Some(Arc::new(Ty::Nullable(join_one(None, a, b)?))),
      (Ty::Nullable(a), Ty::Nullable(b), Some(Ty::Nullable(e))) => Some(Arc::new(Ty::Nullable(join_one(Some(e), a, b)?))),
      (Ty::Nullable(a), o, None) | (o, Ty::Nullable(a), None) if !matches!(o, Ty::Nil) => {
        Some(Arc::new(Ty::Nullable(join_one(None, a, &Arc::new(o.clone()))?)))
      }
      (Ty::Nullable(a), o, Some(Ty::Nullable(e))) | (o, Ty::Nullable(a), Some(Ty::Nullable(e))) if !matches!(o, Ty::Nil) => {
        Some(Arc::new(Ty::Nullable(join_one(Some(e), a, &Arc::new(o.clone()))?)))
      }
      _ => None,
    }
  }

  /// Check whether `ty` satisfies a trait obligation `expected_trait` using only `CoreLintEnv` and `CORE_STDLIB_INDEX`.
  pub(super) fn type_implements_trait(
    &self,
    ty: &Ty,
    expected_trait: &CalcitTrait,
    ns: &str,
    tv_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  ) -> bool {
    self.type_implements_trait_with_visited(ty, expected_trait, ns, tv_bounds, &mut HashSet::new())
  }

  fn type_implements_trait_with_visited(
    &self,
    raw_ty: &Ty,
    expected_trait: &CalcitTrait,
    ns: &str,
    tv_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
    visited: &mut HashSet<String>,
  ) -> bool {
    let unfolded = self.unfold_raw(raw_ty, ns);
    let ty = unfolded.as_ref();
    if matches!(ty, Ty::Never) {
      return true;
    }
    if let Ty::TypeVar(v) = ty {
      return tv_bounds
        .get(Ty::canonical_type_var_name(v))
        .or_else(|| tv_bounds.get(v))
        .is_some_and(|bs| bs.iter().any(|b| trait_proves_trait(&self.hydrate_trait(b, ns), expected_trait)));
    }
    if let Some((uk, members)) = self.resolve_closed_union_members(ty, ns) {
      if uk.starts_with("BranchJoin:")
        && !(matches!(expected_trait.name.ref_str(), "Debug" | "Eq" | "Hash") && Ty::trait_is_core_ref(expected_trait))
      {
        return false;
      }
      if !visited.insert(uk) {
        return true;
      }
      return !members.is_empty()
        && members
          .iter()
          .all(|m| self.type_implements_trait_with_visited(m, expected_trait, ns, tv_bounds, visited));
    }
    let has_core = |names: &[&str]| names.contains(&expected_trait.name.ref_str()) && Ty::trait_is_core_ref(expected_trait);
    if let Some(t) = self.resolve_trait(ty, ns) {
      return trait_proves_trait(&t, expected_trait)
        || (!matches!(ty, Ty::DynTrait(_)) && has_core(builtin_primitive_traits(&Ty::trait_bound(t))));
    }
    if let Ty::TraitSet(ts) = ty {
      return ts.iter().any(|t| trait_proves_trait(t, expected_trait));
    }
    let has_attached = |impls: &[Arc<crate::calcit::CalcitImpl>]| {
      impls
        .iter()
        .any(|i| i.origin().is_some_and(|o| trait_proves_trait(o, expected_trait)))
    };
    if let Some((sd, _)) = self.resolve_struct(ty, ns) {
      return has_attached(&sd.impls)
        || self.program_has_impl_for_nominal(expected_trait, Some(&sd), None)
        || has_core(Ty::BUILTIN_STRUCT_TRAIT_NAMES);
    }
    if let Some((ed, _)) = self.resolve_enum(ty, ns) {
      return has_attached(ed.impls())
        || self.program_has_impl_for_nominal(expected_trait, None, Some(&ed))
        || (matches!(
          ed.definition_ref().map(AsRef::as_ref),
          Some("calcit.core/Option" | "calcit.core/Result")
        ) && has_core(&["Mappable"]))
        || has_core(Ty::BUILTIN_ENUM_TRAIT_NAMES);
    }
    has_core(builtin_primitive_traits(ty))
  }

  fn hydrate_trait(&self, t: &Arc<CalcitTrait>, ns: &str) -> Arc<CalcitTrait> {
    if !t.requires.is_empty() {
      return t.clone();
    }
    let lookup = |k: &str| self.traits.get(k).or_else(|| CORE_STDLIB_INDEX.traits.get(k));
    t.definition_ref
      .as_deref()
      .and_then(lookup)
      .or_else(|| t.definition_ref.is_none().then(|| lookup(&format!("{ns}/{}", t.name))).flatten())
      .cloned()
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
        .is_some_and(|(rs, _)| same_struct_identity(&rs, s))
    }) || target_enum.is_some_and(|e| self.resolve_enum(recv_ty, imp_ns).is_some_and(|(re, _)| same_enum_identity(&re, e)))
  }

  fn program_has_impl_for_nominal(
    &self,
    expected_trait: &CalcitTrait,
    target_struct: Option<&Arc<CalcitStructDef>>,
    target_enum: Option<&Arc<CalcitEnumDef>>,
  ) -> bool {
    self.impls.iter().any(|(imp_ns, imp)| {
      imp.origin.as_ref().is_some_and(|o| trait_proves_trait(o, expected_trait))
        && imp.methods.iter().any(|(_, m)| {
          m.ty
            .resolve_to_fn()
            .and_then(|sig| sig.arg_types.first().cloned())
            .is_some_and(|r| self.impl_method_matches_nominal(imp_ns, &r, target_struct, target_enum))
        })
    })
  }
}

pub(super) fn same_struct_identity(a: &Arc<CalcitStructDef>, b: &Arc<CalcitStructDef>) -> bool {
  Arc::ptr_eq(a, b)
    || match (&a.definition_ref, &b.definition_ref) {
      (Some(ra), Some(rb)) => ra == rb && a.name == b.name && a.fields == b.fields,
      _ => a.name == b.name && a.fields == b.fields && a.generics.len() == b.generics.len(),
    }
}

pub(super) fn same_enum_identity(a: &Arc<CalcitEnumDef>, b: &Arc<CalcitEnumDef>) -> bool {
  Arc::ptr_eq(a, b)
    || match (a.definition_ref(), b.definition_ref()) {
      (Some(ra), Some(rb)) if ra.as_ref() == "calcit.core/AnonymousEnum" || rb.as_ref() == "calcit.core/AnonymousEnum" => {
        ra == rb && a.variants() == b.variants()
      }
      (Some(ra), Some(rb)) => ra == rb && a.name() == b.name() && a.variants().len() == b.variants().len(),
      _ => a.name() == b.name() && a.variants().len() == b.variants().len() && a.generics().len() == b.generics().len(),
    }
}

pub(super) fn trait_proves_trait(actual: &CalcitTrait, expected: &CalcitTrait) -> bool {
  let direct = match (actual.definition_ref.as_deref(), expected.definition_ref.as_deref()) {
    (Some(ra), Some(rb)) => ra == rb,
    _ => actual.name == expected.name,
  };
  direct || actual.requires.iter().any(|req| trait_proves_trait(req, expected))
}

pub(super) fn builtin_primitive_traits(ty: &Ty) -> &'static [&'static str] {
  match ty {
    Ty::OpenFamily(OpenTypeFamily::Struct) => Ty::BUILTIN_STRUCT_TRAIT_NAMES,
    Ty::Tuple(slots) => Ty::builtin_tuple_trait_names(slots),
    Ty::Fn(_) | Ty::DynFn => &["Debug", "Eq", "Hash"],
    Ty::Any | Ty::BufList => Ty::builtin_core_trait_names_for_impl_list("&core-ref-impls"),
    Ty::Union(u) if u.name.ref_str() == "BranchJoin" => &[],
    Ty::StructDef(_) | Ty::EnumDef(_) | Ty::TraitDef(_) | Ty::ImplDef(_) | Ty::TraitSet(_) | Ty::Union(_) => {
      &["Debug", "Eq", "Hash", "Compare"]
    }
    Ty::OpenFamily(f) if f.is_def_meta() => &["Debug", "Eq", "Hash", "Compare"],
    _ => ty
      .core_impl_list_symbol()
      .map(Ty::builtin_core_trait_names_for_impl_list)
      .unwrap_or(&[]),
  }
}

pub(super) fn primitive_methods_symbol(ty: &Ty) -> Option<&'static str> {
  match ty {
    Ty::List(_) | Ty::Tuple(_) => Some("&core-list-methods"),
    Ty::Map(_, _) => Some("&core-map-methods"),
    Ty::Set(_) => Some("&core-set-methods"),
    Ty::String => Some("&core-string-methods"),
    Ty::Number | Ty::Numeric(_) => Some("&core-number-methods"),
    Ty::Buffer => Some("&core-buffer-methods"),
    _ => None,
  }
}

/// Recursively check whether a type annotation contains `Dynamic`.
pub fn contains_dynamic_type(ty: &Ty) -> bool {
  ty.contains_dynamic()
}

pub(super) fn simple_fn_sig(
  generics: Vec<Arc<str>>,
  arg_types: Vec<Arc<Ty>>,
  rest_type: Option<Arc<Ty>>,
  return_type: Arc<Ty>,
  features: HashSet<EdnTag>,
) -> CalcitFnTypeAnnotation {
  CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(generics),
    where_bounds: Arc::new(vec![]),
    arg_types,
    return_type,
    fn_kind: SchemaKind::Fn,
    rest_type,
    features: Arc::new(features),
  }
}

pub(super) fn has_never_type_arg(ty: &Ty) -> bool {
  match ty {
    Ty::Never => true,
    Ty::List(i) | Ty::Set(i) | Ty::Ref(i, _) | Ty::Nullable(i) => has_never_type_arg(i),
    Ty::Map(k, v) => has_never_type_arg(k) || has_never_type_arg(v),
    Ty::Tuple(xs) | Ty::Struct(_, xs) | Ty::Enum(_, xs) | Ty::TypeRef(_, xs) => xs.iter().any(|i| has_never_type_arg(i)),
    _ => false,
  }
}

pub(super) fn is_trait_object_safe(trait_def: &CalcitTrait) -> bool {
  let has_self = |ty: &Ty| ty.any_component(|n| matches!(n, Ty::TypeVar(name) if name.trim_start_matches('\'') == "Self"));
  trait_def.method_types.iter().all(|m| {
    m.resolve_to_fn().is_some_and(|sig| {
      !sig.arg_types.is_empty() && !sig.arg_types.iter().skip(1).any(|p| has_self(p)) && !sig.rest_type.as_deref().is_some_and(has_self)
    })
  }) && trait_def.requires.iter().all(|req| is_trait_object_safe(req))
}

pub(super) fn core_option_type(inner: Arc<Ty>) -> Arc<Ty> {
  Ty::core_option_type(inner)
}

pub(super) fn extract_core_option_payload<'a>(env: &CoreLintEnv<'_>, ty: &'a Ty, ns: &str) -> Option<&'a Arc<Ty>> {
  ty.core_option_payload().or_else(|| match ty {
    Ty::Enum(ed, args) if args.len() == 1 => env
      .lookup_enum_by_name("calcit.core/Option", ns)
      .is_some_and(|o| same_enum_identity(ed, &o))
      .then(|| &args[0]),
    _ => None,
  })
}

pub(super) fn fn_type_from_typed_fn(func: &TypedFn) -> Arc<Ty> {
  let rest_elem = func.rest_param.as_ref().map(|rp| match rp.ty.as_ref() {
    Ty::List(inner) => inner.clone(),
    _ => rp.ty.clone(),
  });
  let mut id_gens = Vec::new();
  for ty in func.params.iter().map(|p| &p.ty).chain([&func.return_ty]) {
    if let Ty::TypeVar(v) = ty.as_ref()
      && (v.starts_with("__id_") || v.starts_with("__unused_"))
      && !id_gens.contains(v)
    {
      id_gens.push(v.clone());
    }
  }
  let arg_tys = func.params.iter().map(|p| p.ty.clone()).collect();
  Arc::new(Ty::Fn(Arc::new(simple_fn_sig(
    id_gens,
    arg_tys,
    rest_elem,
    func.return_ty.clone(),
    HashSet::new(),
  ))))
}

pub(super) fn fn_has_static_decode_boundary(env: &CoreLintEnv<'_>, ns: &str, schema: &Ty, f: &TypedFn) -> bool {
  env
    .resolve_to_fn(schema, ns)
    .is_some_and(|s| s.open_reason.0 == Some(FnOpenReason::Decode))
    && !contains_dynamic_type(&f.return_ty)
}

pub(super) fn fn_has_verified_closed_cases(env: &CoreLintEnv<'_>, ns: &str, schema: &Ty) -> bool {
  env.resolve_to_fn(schema, ns).is_some_and(|sig| {
    !sig.cases.is_empty()
      && sig.cases.iter().all(|c| {
        !c.arg_types
          .iter()
          .chain(&c.rest_type)
          .chain([&c.return_type])
          .any(|t| contains_dynamic_type(t))
      })
  })
}

pub(super) fn specialize_trait_method_sig(method_sig: &CalcitFnTypeAnnotation, recv_ty: &Arc<Ty>) -> CalcitFnTypeAnnotation {
  let mut sub = HashMap::new();
  insert_type_var_binding(&mut sub, &Arc::from("Self"), recv_ty.clone());
  let bound_recv = match method_sig.arg_types.first().map(AsRef::as_ref) {
    Some(Ty::TypeVar(tv)) => {
      insert_type_var_binding(&mut sub, tv, recv_ty.clone());
      Some(Ty::canonical_type_var_name(tv).to_owned())
    }
    _ => None,
  };
  let mut out = substitute_fn_sig_types(method_sig, &sub, false);
  if let Some(canon) = bound_recv.as_deref() {
    Arc::make_mut(&mut out.generics).retain(|g| Ty::canonical_type_var_name(g) != canon);
    Arc::make_mut(&mut out.where_bounds).retain(|wb| Ty::canonical_type_var_name(&wb.name) != canon);
  }
  out
}
