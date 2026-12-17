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
use super::generics::{bind_generic_vars, build_type_var_subst, insert_type_var_binding, subst_opt, substitute_fn_sig_types};
use super::stdlib::CORE_STDLIB_INDEX;

impl<'a> CoreLintEnv<'a> {
  pub(super) fn is_subtype(&self, actual: &Ty, expected: &Ty, current_ns: &str) -> bool {
    self.is_subtype_with_assumptions(actual, expected, current_ns, &mut HashSet::new())
  }

  pub(super) fn is_subtype_with_assumptions(
    &self,
    raw_actual: &Ty,
    raw_expected: &Ty,
    current_ns: &str,
    assumed_unions: &mut HashSet<(String, String)>,
  ) -> bool {
    let as_trait = |ty: Arc<Ty>| match ty.as_ref() {
      Ty::TraitDef(t) => Arc::new(Ty::trait_bound(t.clone())),
      _ => ty,
    };
    let u_actual = as_trait(self.unfold_raw(raw_actual, current_ns));
    let u_expected = as_trait(self.unfold_raw(raw_expected, current_ns));
    let (actual, expected) = (u_actual.as_ref(), u_expected.as_ref());

    if matches!(actual, Ty::Never) || actual == expected {
      return true;
    }
    if matches!(expected, Ty::Never) {
      return false;
    }
    let project_assoc = |ty: &Ty| match ty {
      Ty::AssocType(b, a, args) => {
        let p = Ty::project_associated_type_with_args(b.clone(), a.clone(), args.clone());
        (p.as_ref() != ty).then_some(p)
      }
      _ => None,
    };
    match (project_assoc(actual), project_assoc(expected)) {
      (Some(a), Some(e)) => return self.is_subtype_with_assumptions(&a, &e, current_ns, assumed_unions),
      (Some(a), None) => return self.is_subtype_with_assumptions(&a, expected, current_ns, assumed_unions),
      (None, Some(e)) => return self.is_subtype_with_assumptions(actual, &e, current_ns, assumed_unions),
      (None, None) => {}
    }
    if matches!(actual, Ty::Dynamic) || matches!(expected, Ty::Dynamic) {
      return false;
    }
    if matches!((actual, expected), (Ty::Union(u), Ty::OpenFamily(OpenTypeFamily::UnionDef)) if u.name.ref_str() != "BranchJoin") {
      return true;
    }

    // Closed union subtyping (`defunion` and `try` `BranchJoin`) with coinductive cycle assumptions.
    match (
      self.resolve_closed_union_members(actual, current_ns),
      self.resolve_closed_union_members(expected, current_ns),
    ) {
      (Some((u1_key, u1_members)), maybe_u2) => {
        let rhs_key = match maybe_u2 {
          Some((u2_key, _)) => {
            if u1_key == u2_key && !u1_key.starts_with("BranchJoin:") {
              return true;
            }
            u2_key
          }
          None => format!("ty:{}", self.structural_type_identity_key(&u_expected, current_ns)),
        };
        let pair = (u1_key, rhs_key);
        if !assumed_unions.insert(pair.clone()) {
          return true;
        }
        let ok = !u1_members.is_empty()
          && u1_members
            .iter()
            .all(|m| self.is_subtype_with_assumptions(m, expected, current_ns, assumed_unions));
        assumed_unions.remove(&pair);
        return ok;
      }
      (None, Some((_, u2_members))) => {
        return u2_members
          .iter()
          .any(|m| self.is_subtype_with_assumptions(actual, m, current_ns, assumed_unions));
      }
      (None, None) => {}
    }

    // Closed family headers (`AnyStruct`, `AnyEnum`, `AnyFn`).
    if (expected.is_any_struct_family() && (actual.is_any_struct_family() || self.resolve_struct(actual, current_ns).is_some()))
      || (expected.is_any_enum_family() && (actual.is_any_enum_family() || self.resolve_enum(actual, current_ns).is_some()))
      || (expected.is_any_fn_family() && (actual.is_any_fn_family() || self.resolve_to_fn(actual, current_ns).is_some()))
    {
      return true;
    }
    if let Ty::Enum(exp_def, exp_args) = expected
      && exp_args.is_empty()
      && Ty::is_anonymous_enum_def(exp_def)
      && !exp_def.variants().is_empty()
      && let Some((act_def, act_args)) = self.resolve_enum(actual, current_ns)
      && !Ty::is_anonymous_enum_def(&act_def)
    {
      let act_subst = build_type_var_subst(act_def.generics(), &act_args);
      if exp_def.variants().iter().all(|ev| {
        act_def.find_variant_by_name(ev.tag.ref_str()).is_some_and(|av| {
          ev.payload_types().len() == av.payload_types().len()
            && ev
              .payload_types()
              .iter()
              .zip(av.payload_types())
              .all(|(ep, ap)| self.is_subtype_with_assumptions(&subst_opt(ap, &act_subst), ep, current_ns, assumed_unions))
        })
      }) {
        return true;
      }
    }

    let sub_slice = |a1: &[Arc<Ty>], a2: &[Arc<Ty>], assumed: &mut HashSet<(String, String)>| {
      a1.len() == a2.len()
        && a1
          .iter()
          .zip(a2)
          .all(|(x, y)| self.is_subtype_with_assumptions(x, y, current_ns, assumed))
    };
    let nominal_args_ok = |no_gen: bool, a1: &[Arc<Ty>], a2: &[Arc<Ty>], assumed: &mut HashSet<(String, String)>| {
      if no_gen {
        a1.is_empty() && a2.is_empty()
      } else {
        sub_slice(a1, a2, assumed)
      }
    };

    if let (Some((s1, a1)), Some((s2, a2))) = (self.resolve_struct(actual, current_ns), self.resolve_struct(expected, current_ns)) {
      return same_struct_identity(&s1, &s2)
        && nominal_args_ok(s1.generics.is_empty() && s2.generics.is_empty(), &a1, &a2, assumed_unions);
    }
    if let (Some((e1, a1)), Some((e2, a2))) = (self.resolve_enum(actual, current_ns), self.resolve_enum(expected, current_ns)) {
      return same_enum_identity(&e1, &e2)
        && nominal_args_ok(e1.generics().is_empty() && e2.generics().is_empty(), &a1, &a2, assumed_unions);
    }
    if let (Some(t1), Some(t2)) = (self.resolve_trait(actual, current_ns), self.resolve_trait(expected, current_ns))
      && matches!(actual, Ty::DynTrait(_)) == matches!(expected, Ty::DynTrait(_))
    {
      return trait_proves_trait(&t1, &t2);
    }
    if let Some(result) = actual.leaf_subtype_relation(expected) {
      return result;
    }

    match (actual, expected) {
      (Ty::AssocType(ab, aa, a_args), Ty::AssocType(eb, ea, e_args)) => {
        aa == ea && self.is_subtype_with_assumptions(ab, eb, current_ns, assumed_unions) && sub_slice(a_args, e_args, assumed_unions)
      }
      (Ty::List(a), Ty::List(b))
      | (Ty::Set(a), Ty::Set(b))
      | (Ty::Variadic(a), Ty::Variadic(b))
      | (Ty::Nullable(a), Ty::Nullable(b)) => self.is_subtype_with_assumptions(a, b, current_ns, assumed_unions),
      (Ty::Map(k1, v1), Ty::Map(k2, v2)) => {
        self.is_subtype_with_assumptions(k1, k2, current_ns, assumed_unions)
          && self.is_subtype_with_assumptions(v1, v2, current_ns, assumed_unions)
      }
      (Ty::Tuple(i1), Ty::Tuple(i2)) => sub_slice(i1, i2, assumed_unions),
      (Ty::Tuple(items), Ty::List(elem)) => items
        .iter()
        .all(|i| self.is_subtype_with_assumptions(i, elem, current_ns, assumed_unions)),
      (Ty::Ref(a, _), Ty::Ref(b, _)) => {
        self.is_subtype_with_assumptions(a, b, current_ns, assumed_unions)
          && self.is_subtype_with_assumptions(b, a, current_ns, assumed_unions)
      }
      (Ty::StructDef(s1), Ty::StructDef(s2)) => same_struct_identity(s1, s2),
      (Ty::EnumDef(e1), Ty::EnumDef(e2)) => same_enum_identity(e1, e2),
      (Ty::Tag, Ty::OpenFamily(OpenTypeFamily::UnionDef)) => true,
      (Ty::Tag, Ty::Union(u)) => u.name.ref_str() != "BranchJoin",
      (Ty::Fn(f1), Ty::Fn(f2)) => self.fn_is_subtype(f1, f2, current_ns, assumed_unions),
      (Ty::TypeVar(v1), Ty::TypeVar(v2)) => canonical_type_var_name(v1) == canonical_type_var_name(v2),
      (Ty::TypeRef(n1, a1), Ty::TypeRef(n2, a2)) => Ty::type_ref_names_match_symmetric(n1, n2) && sub_slice(a1, a2, assumed_unions),
      (_, Ty::Nullable(b)) => self.is_subtype_with_assumptions(actual, b, current_ns, assumed_unions),
      _ => false,
    }
  }

  pub(super) fn fn_is_subtype(
    &self,
    f1: &CalcitFnTypeAnnotation,
    f2: &CalcitFnTypeAnnotation,
    current_ns: &str,
    assumed_unions: &mut HashSet<(String, String)>,
  ) -> bool {
    if !f1.cases.is_empty() {
      return if !f2.cases.is_empty() {
        f2.cases
          .iter()
          .all(|c2| f1.cases.iter().any(|c1| self.fn_is_subtype(c1, c2, current_ns, assumed_unions)))
      } else {
        f1.cases.iter().any(|c1| self.fn_is_subtype(c1, f2, current_ns, assumed_unions))
      };
    }

    let skolemize = |sig: &CalcitFnTypeAnnotation, sub: &HashMap<Arc<str>, Arc<Ty>>| {
      let mut out = substitute_fn_sig_types(sig, sub, false);
      out.generics = Arc::new(vec![]);
      out.where_bounds = Arc::new(vec![]);
      out
    };

    if !f1.generics.is_empty() && f1.generics.len() == f2.generics.len() {
      let alpha = |sig: &CalcitFnTypeAnnotation| {
        let mut sub = HashMap::new();
        for (i, g) in sig.generics.iter().enumerate() {
          insert_type_var_binding(&mut sub, g, Arc::new(Ty::TypeVar(Arc::from(format!("#alpha_{i}")))));
        }
        let bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>> = sig
          .where_bounds
          .iter()
          .filter_map(|wb| {
            let Ty::TypeVar(sk) = sub.get(canonical_type_var_name(&wb.name)).map(Arc::as_ref)? else {
              return None;
            };
            Some((sk.clone(), wb.traits.to_vec()))
          })
          .collect();
        (skolemize(sig, &sub), bounds)
      };
      let ((s1, b1), (s2, b2)) = (alpha(f1), alpha(f2));
      if !b1.iter().all(|(sk, reqs)| {
        let sk_ty = Ty::TypeVar(sk.clone());
        reqs.iter().all(|req| self.type_implements_trait(&sk_ty, req, current_ns, &b2))
      }) || f1.where_bounds.iter().any(|wb| {
        let canon = canonical_type_var_name(&wb.name);
        !f1.generics.iter().any(|g| canonical_type_var_name(g) == canon)
      }) {
        return false;
      }
      return self.fn_is_subtype(&s1, &s2, current_ns, assumed_unions);
    }

    if !f1.generics.is_empty() && f2.generics.is_empty() {
      let generics = f1.generics.as_slice();
      let mut bindings = HashMap::new();
      for (idx, exp_p) in f2.arg_types.iter().enumerate() {
        if let Some(act_tmpl) = f1.arg_types.get(idx).or(f1.rest_type.as_ref())
          && !bind_generic_vars(self, act_tmpl, exp_p, generics, &mut bindings, current_ns)
        {
          return false;
        }
      }
      if let (Some(r1), Some(r2)) = (&f1.rest_type, &f2.rest_type)
        && !bind_generic_vars(self, r1, r2, generics, &mut bindings, current_ns)
      {
        return false;
      }
      let _ = bind_generic_vars(self, &f1.return_type, &f2.return_type, generics, &mut bindings, current_ns);
      for g in generics {
        let bare = canonical_type_var_name(g);
        if !bindings.contains_key(bare) && !bindings.contains_key(format!("'{bare}").as_str()) {
          insert_type_var_binding(&mut bindings, g, Arc::new(Ty::Never));
        }
      }
      let empty = HashMap::new();
      for wb in f1.where_bounds.iter() {
        if let Some(b_ty) = bindings.get(canonical_type_var_name(&wb.name)).or_else(|| bindings.get(&wb.name))
          && !wb
            .traits
            .iter()
            .all(|req| self.type_implements_trait(b_ty, req, current_ns, &empty))
        {
          return false;
        }
      }
      return self.fn_is_subtype(&skolemize(f1, &bindings), f2, current_ns, assumed_unions);
    }

    if f1.generics.is_empty() && !f2.generics.is_empty() {
      static NEXT_SKOLEM_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
      let mut sub2 = HashMap::new();
      for g2 in f2.generics.iter() {
        let id = NEXT_SKOLEM_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        insert_type_var_binding(&mut sub2, g2, Arc::new(Ty::TypeVar(Arc::from(format!("#skolem_{id}")))));
      }
      return self.fn_is_subtype(f1, &skolemize(f2, &sub2), current_ns, assumed_unions);
    }

    let (a_ar, e_ar) = (f1.call_arity(), f2.call_arity());
    let arity_ok = a_ar.min <= e_ar.min
      && match (a_ar.max, e_ar.max) {
        (None, _) => true,
        (Some(a_max), Some(e_max)) => e_max <= a_max,
        (Some(_), None) => false,
      };
    if !arity_ok {
      return false;
    }
    for idx in 0..f1.arg_types.len().max(f2.arg_types.len()) {
      let Some(expected) = f2.arg_types.get(idx).or(f2.rest_type.as_ref()) else {
        continue;
      };
      let Some(actual) = f1.arg_types.get(idx).or(f1.rest_type.as_ref()) else {
        return false;
      };
      if !self.is_subtype_with_assumptions(expected, actual, current_ns, assumed_unions) {
        return false;
      }
    }
    let rest_ok = match (&f1.rest_type, &f2.rest_type) {
      (Some(r1), Some(r2)) => self.is_subtype_with_assumptions(r2, r1, current_ns, assumed_unions),
      _ => true,
    };
    rest_ok && self.is_subtype_with_assumptions(&f1.return_type, &f2.return_type, current_ns, assumed_unions)
  }

  pub(super) fn types_equivalent(&self, a: &Ty, b: &Ty, current_ns: &str) -> bool {
    self.is_subtype(a, b, current_ns) && self.is_subtype(b, a, current_ns)
  }

  /// Expected-type-guided join ($\tau_1 \sqcup_E \tau_2$) for branches (`if` / `match`).
  pub(super) fn join_types_with_expected(
    &self,
    expected: &Arc<Ty>,
    left: &Arc<Ty>,
    right: &Arc<Ty>,
    current_ns: &str,
  ) -> Option<Arc<Ty>> {
    if !contains_dynamic_type(expected)
      && self.resolve_closed_union_members(expected, current_ns).is_some()
      && self.is_subtype(left, expected, current_ns)
      && self.is_subtype(right, expected, current_ns)
    {
      return Some(expected.clone());
    }
    if let Some(joined) = self.join_types(left, right, current_ns) {
      return Some(joined);
    }
    if contains_dynamic_type(expected) {
      return None;
    }
    self.join_structural(
      Some(&self.unfold_type_alias(expected, current_ns)),
      &self.unfold_type_alias(left, current_ns),
      &self.unfold_type_alias(right, current_ns),
      current_ns,
    )
  }

  /// Least Upper Bound ($\tau_1 \sqcup \tau_2$) in the Typed Core subtyping lattice.
  pub(super) fn join_types(&self, left: &Arc<Ty>, right: &Arc<Ty>, current_ns: &str) -> Option<Arc<Ty>> {
    let (u_l, u_r) = (self.unfold_type_alias(left, current_ns), self.unfold_type_alias(right, current_ns));
    if matches!(u_l.as_ref(), Ty::Never) {
      return Some(right.clone());
    }
    if matches!(u_r.as_ref(), Ty::Never) {
      return Some(left.clone());
    }
    if contains_dynamic_type(&u_l) || contains_dynamic_type(&u_r) {
      return None;
    }
    if self.is_subtype(&u_l, &u_r, current_ns) {
      return Some(right.clone());
    }
    if self.is_subtype(&u_r, &u_l, current_ns) {
      return Some(left.clone());
    }
    if let Some(joined) = self.join_structural(None, &u_l, &u_r, current_ns) {
      return Some(joined);
    }
    if (u_l.is_any_struct_family() && (u_r.is_any_struct_family() || self.resolve_struct(&u_r, current_ns).is_some()))
      || (u_r.is_any_struct_family() && self.resolve_struct(&u_l, current_ns).is_some())
    {
      return Some(Arc::new(Ty::OpenFamily(OpenTypeFamily::Struct)));
    }
    if let (Some((e1, _)), Some((e2, _))) = (self.resolve_enum(&u_l, current_ns), self.resolve_enum(&u_r, current_ns))
      && Ty::is_anonymous_enum_def(&e1)
      && Ty::is_anonymous_enum_def(&e2)
    {
      return Some(Arc::new(Ty::enum_type(crate::calcit::internal_anonymous_enum_def())));
    }
    if (u_l.is_any_fn_family() && (u_r.is_any_fn_family() || self.resolve_to_fn(&u_r, current_ns).is_some()))
      || (u_r.is_any_fn_family() && self.resolve_to_fn(&u_l, current_ns).is_some())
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
    let join_one = |exp: Option<&Arc<Ty>>, a: &Arc<Ty>, b: &Arc<Ty>| match exp {
      Some(e) => self.join_types_with_expected(e, a, b, ns),
      None => self.join_types(a, b, ns),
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

    let join_unary = |extract: fn(&Ty) -> Option<&Arc<Ty>>, wrap: fn(Arc<Ty>) -> Ty, a: &Arc<Ty>, b: &Arc<Ty>| -> Option<Arc<Ty>> {
      let e = match u_exp {
        None => None,
        Some(exp) => Some(extract(exp)?),
      };
      Some(Arc::new(wrap(join_one(e, a, b)?)))
    };
    match (u_l.as_ref(), u_r.as_ref()) {
      (Ty::List(a), Ty::List(b)) => join_unary(|t| if let Ty::List(x) = t { Some(x) } else { None }, Ty::List, a, b),
      (Ty::Set(a), Ty::Set(b)) => join_unary(|t| if let Ty::Set(x) = t { Some(x) } else { None }, Ty::Set, a, b),
      (Ty::Map(k1, v1), Ty::Map(k2, v2)) => {
        let (ke, ve) = match u_exp.map(Arc::as_ref) {
          None => (None, None),
          Some(Ty::Map(k, v)) => (Some(k), Some(v)),
          _ => return None,
        };
        Some(Arc::new(Ty::Map(join_one(ke, k1, k2)?, join_one(ve, v1, v2)?)))
      }
      (Ty::Tuple(t1), Ty::Tuple(t2)) => {
        let te = match u_exp.map(Arc::as_ref) {
          None => None,
          Some(Ty::Tuple(xs)) => Some(xs.as_slice()),
          _ => return None,
        };
        Some(Arc::new(Ty::Tuple(join_list(te, t1, t2)?)))
      }
      (Ty::Nullable(a), Ty::Nullable(b)) => join_unary(|t| if let Ty::Nullable(x) = t { Some(x) } else { None }, Ty::Nullable, a, b),
      (Ty::Nullable(a), other) | (other, Ty::Nullable(a)) if !matches!(other, Ty::Nil) => join_unary(
        |t| if let Ty::Nullable(x) = t { Some(x) } else { None },
        Ty::Nullable,
        a,
        &Arc::new(other.clone()),
      ),
      _ => None,
    }
  }

  /// Check whether `ty` satisfies a trait obligation `expected_trait` using only `CoreLintEnv` and `CORE_STDLIB_INDEX`.
  pub(super) fn type_implements_trait(
    &self,
    ty: &Ty,
    expected_trait: &CalcitTrait,
    current_ns: &str,
    type_var_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  ) -> bool {
    self.type_implements_trait_with_visited(ty, expected_trait, current_ns, type_var_bounds, &mut HashSet::new())
  }

  fn type_implements_trait_with_visited(
    &self,
    raw_ty: &Ty,
    expected_trait: &CalcitTrait,
    current_ns: &str,
    type_var_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
    visited_unions: &mut HashSet<String>,
  ) -> bool {
    let unfolded = self.unfold_raw(raw_ty, current_ns);
    let ty = unfolded.as_ref();

    if matches!(ty, Ty::Never) {
      return true;
    }
    if let Ty::TypeVar(var_name) = ty {
      return type_var_bounds
        .get(canonical_type_var_name(var_name))
        .or_else(|| type_var_bounds.get(var_name))
        .is_some_and(|bs| {
          bs.iter()
            .any(|b| trait_proves_trait(&self.hydrate_trait(b, current_ns), expected_trait))
        });
    }
    if let Some((union_key, members)) = self.resolve_closed_union_members(ty, current_ns) {
      if union_key.starts_with("BranchJoin:")
        && !(matches!(expected_trait.name.ref_str(), "Debug" | "Eq" | "Hash") && Ty::trait_is_core_ref(expected_trait))
      {
        return false;
      }
      if !visited_unions.insert(union_key) {
        return true;
      }
      return !members.is_empty()
        && members
          .iter()
          .all(|m| self.type_implements_trait_with_visited(m, expected_trait, current_ns, type_var_bounds, visited_unions));
    }
    let has_core = |names: &[&str]| names.contains(&expected_trait.name.ref_str()) && Ty::trait_is_core_ref(expected_trait);
    if let Some(t) = self.resolve_trait(ty, current_ns) {
      return trait_proves_trait(&t, expected_trait)
        || (!matches!(ty, Ty::DynTrait(_)) && has_core(builtin_primitive_traits(&Ty::trait_bound(t))));
    }
    if let Ty::TraitSet(ts) = ty {
      return ts.iter().any(|t| trait_proves_trait(t, expected_trait));
    }

    let has_attached = |impls: &[Arc<crate::calcit::CalcitImpl>]| {
      impls
        .iter()
        .any(|imp| imp.origin().is_some_and(|o| trait_proves_trait(o, expected_trait)))
    };
    if let Some((sd, _)) = self.resolve_struct(ty, current_ns) {
      return has_attached(&sd.impls)
        || self.program_has_impl_for_nominal(expected_trait, Some(&sd), None)
        || has_core(Ty::BUILTIN_STRUCT_TRAIT_NAMES);
    }
    if let Some((ed, _)) = self.resolve_enum(ty, current_ns) {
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

  fn hydrate_trait(&self, t: &Arc<CalcitTrait>, current_ns: &str) -> Arc<CalcitTrait> {
    if !t.requires.is_empty() {
      return t.clone();
    }
    let lookup = |k: &str| self.traits.get(k).or_else(|| CORE_STDLIB_INDEX.traits.get(k));
    t.definition_ref
      .as_deref()
      .and_then(lookup)
      .or_else(|| {
        t.definition_ref
          .is_none()
          .then(|| lookup(&format!("{current_ns}/{}", t.name)))
          .flatten()
      })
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
      imp.origin.as_ref().is_some_and(|origin| trait_proves_trait(origin, expected_trait))
        && imp.methods.iter().any(|(_, m)| {
          m.ty
            .resolve_to_fn()
            .and_then(|sig| sig.arg_types.first().cloned())
            .is_some_and(|recv_ty| self.impl_method_matches_nominal(imp_ns, &recv_ty, target_struct, target_enum))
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

pub(super) fn canonical_type_var_name(name: &str) -> &str {
  Ty::canonical_type_var_name(name)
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
      .is_some_and(|opt| same_enum_identity(ed, &opt))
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
  for ty in func.params.iter().map(|p| &p.ty).chain(std::iter::once(&func.return_ty)) {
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
          .chain(c.rest_type.iter())
          .chain(std::iter::once(&c.return_type))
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
      Some(canonical_type_var_name(tv).to_owned())
    }
    _ => None,
  };
  let mut out = substitute_fn_sig_types(method_sig, &sub, false);
  if let Some(canon) = bound_recv.as_deref() {
    Arc::make_mut(&mut out.generics).retain(|g| canonical_type_var_name(g) != canon);
    Arc::make_mut(&mut out.where_bounds).retain(|wb| canonical_type_var_name(&wb.name) != canon);
  }
  out
}
