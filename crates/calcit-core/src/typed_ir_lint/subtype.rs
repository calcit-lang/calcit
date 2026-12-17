//! Subtyping, type equivalence, join lattice, trait implementation evidence,
//! and nominal/trait identity helpers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  CalcitEnumDef, CalcitFnTypeAnnotation, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation, FnOpenReason, SchemaKind,
};
use crate::typed_ir::TypedFn;

use super::env::CoreLintEnv;
use super::generics::{bind_generic_vars, build_type_var_subst, insert_type_var_binding, subst_opt, substitute_fn_sig_types};
use super::stdlib::CORE_STDLIB_INDEX;

impl<'a> CoreLintEnv<'a> {
  pub(super) fn is_subtype(&self, actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation, current_ns: &str) -> bool {
    self.is_subtype_with_assumptions(actual, expected, current_ns, &mut HashSet::new())
  }

  pub(super) fn is_subtype_with_assumptions(
    &self,
    raw_actual: &CalcitTypeAnnotation,
    raw_expected: &CalcitTypeAnnotation,
    current_ns: &str,
    assumed_unions: &mut HashSet<(String, String)>,
  ) -> bool {
    // A trait descriptor value (`TraitDef`) denotes the same type as `TraitSet([t])`.
    let as_trait_ty = |ty: Arc<CalcitTypeAnnotation>| match ty.as_ref() {
      CalcitTypeAnnotation::TraitDef(t) => Arc::new(CalcitTypeAnnotation::trait_bound(t.clone())),
      _ => ty,
    };
    let unfolded_actual = as_trait_ty(self.unfold_raw(raw_actual, current_ns));
    let unfolded_expected = as_trait_ty(self.unfold_raw(raw_expected, current_ns));
    let (actual, expected) = (unfolded_actual.as_ref(), unfolded_expected.as_ref());

    if matches!(actual, CalcitTypeAnnotation::Never) {
      return true;
    }
    if matches!(expected, CalcitTypeAnnotation::Never) {
      return false;
    }
    if actual == expected {
      return true;
    }
    let project_assoc = |ty: &CalcitTypeAnnotation| match ty {
      CalcitTypeAnnotation::AssocType(b, a, args) => {
        let p = CalcitTypeAnnotation::project_associated_type_with_args(b.clone(), a.clone(), args.clone());
        (p.as_ref() != ty).then_some(p)
      }
      _ => None,
    };
    match (project_assoc(actual), project_assoc(expected)) {
      (Some(a_proj), Some(e_proj)) => return self.is_subtype_with_assumptions(&a_proj, &e_proj, current_ns, assumed_unions),
      (Some(a_proj), None) => return self.is_subtype_with_assumptions(&a_proj, expected, current_ns, assumed_unions),
      (None, Some(e_proj)) => return self.is_subtype_with_assumptions(actual, &e_proj, current_ns, assumed_unions),
      (None, None) => {}
    }
    if matches!(actual, CalcitTypeAnnotation::Dynamic) || matches!(expected, CalcitTypeAnnotation::Dynamic) {
      return false;
    }
    if matches!(
      (actual, expected),
      (
        CalcitTypeAnnotation::Union(u),
        CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::UnionDef)
      ) if u.name.ref_str() != "BranchJoin"
    ) {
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
            if u1_key == u2_key && !u1_key.starts_with("BranchJoin:") && !u2_key.starts_with("BranchJoin:") {
              return true;
            }
            u2_key
          }
          None => format!("ty:{}", self.structural_type_identity_key(&unfolded_expected, current_ns)),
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
    if let CalcitTypeAnnotation::Enum(expected_def, expected_args) = expected
      && expected_args.is_empty()
      && CalcitTypeAnnotation::is_anonymous_enum_def(expected_def)
      && !expected_def.variants().is_empty()
      && let Some((actual_def, actual_args)) = self.resolve_enum(actual, current_ns)
      && !CalcitTypeAnnotation::is_anonymous_enum_def(&actual_def)
    {
      let actual_subst = build_type_var_subst(actual_def.generics(), &actual_args);
      if expected_def.variants().iter().all(|ev| {
        actual_def.find_variant_by_name(ev.tag.ref_str()).is_some_and(|av| {
          ev.payload_types().len() == av.payload_types().len()
            && ev
              .payload_types()
              .iter()
              .zip(av.payload_types().iter())
              .all(|(ep, ap)| self.is_subtype_with_assumptions(&subst_opt(ap, &actual_subst), ep, current_ns, assumed_unions))
        })
      }) {
        return true;
      }
    }

    let sub_slice = |a1: &[Arc<CalcitTypeAnnotation>], a2: &[Arc<CalcitTypeAnnotation>], assumed: &mut HashSet<(String, String)>| {
      a1.len() == a2.len()
        && a1
          .iter()
          .zip(a2.iter())
          .all(|(x, y)| self.is_subtype_with_assumptions(x, y, current_ns, assumed))
    };

    if let (Some((s1, a1)), Some((s2, a2))) = (self.resolve_struct(actual, current_ns), self.resolve_struct(expected, current_ns)) {
      return same_struct_identity(&s1, &s2)
        && if s1.generics.is_empty() && s2.generics.is_empty() {
          a1.is_empty() && a2.is_empty()
        } else {
          sub_slice(&a1, &a2, assumed_unions)
        };
    }
    if let (Some((e1, a1)), Some((e2, a2))) = (self.resolve_enum(actual, current_ns), self.resolve_enum(expected, current_ns)) {
      return same_enum_identity(&e1, &e2)
        && if e1.generics().is_empty() && e2.generics().is_empty() {
          a1.is_empty() && a2.is_empty()
        } else {
          sub_slice(&a1, &a2, assumed_unions)
        };
    }
    if let (Some(t1), Some(t2)) = (self.resolve_trait(actual, current_ns), self.resolve_trait(expected, current_ns))
      && matches!(actual, CalcitTypeAnnotation::DynTrait(_)) == matches!(expected, CalcitTypeAnnotation::DynTrait(_))
    {
      return trait_proves_trait(&t1, &t2);
    }
    if let Some(result) = actual.leaf_subtype_relation(expected) {
      return result;
    }

    match (actual, expected) {
      (CalcitTypeAnnotation::AssocType(ab, aa, a_args), CalcitTypeAnnotation::AssocType(eb, ea, e_args)) => {
        aa == ea && self.is_subtype_with_assumptions(ab, eb, current_ns, assumed_unions) && sub_slice(a_args, e_args, assumed_unions)
      }
      (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b))
      | (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b))
      | (CalcitTypeAnnotation::Variadic(a), CalcitTypeAnnotation::Variadic(b))
      | (CalcitTypeAnnotation::Nullable(a), CalcitTypeAnnotation::Nullable(b)) => {
        self.is_subtype_with_assumptions(a, b, current_ns, assumed_unions)
      }
      (CalcitTypeAnnotation::Map(k1, v1), CalcitTypeAnnotation::Map(k2, v2)) => {
        self.is_subtype_with_assumptions(k1, k2, current_ns, assumed_unions)
          && self.is_subtype_with_assumptions(v1, v2, current_ns, assumed_unions)
      }
      (CalcitTypeAnnotation::Tuple(i1), CalcitTypeAnnotation::Tuple(i2)) => sub_slice(i1, i2, assumed_unions),
      (CalcitTypeAnnotation::Tuple(items), CalcitTypeAnnotation::List(elem)) => items
        .iter()
        .all(|item| self.is_subtype_with_assumptions(item, elem, current_ns, assumed_unions)),
      (CalcitTypeAnnotation::Ref(a, _), CalcitTypeAnnotation::Ref(b, _)) => {
        self.is_subtype_with_assumptions(a, b, current_ns, assumed_unions)
          && self.is_subtype_with_assumptions(b, a, current_ns, assumed_unions)
      }
      (CalcitTypeAnnotation::StructDef(s1), CalcitTypeAnnotation::StructDef(s2)) => same_struct_identity(s1, s2),
      (CalcitTypeAnnotation::EnumDef(e1), CalcitTypeAnnotation::EnumDef(e2)) => same_enum_identity(e1, e2),
      (CalcitTypeAnnotation::Tag, CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::UnionDef)) => true,
      (CalcitTypeAnnotation::Tag, CalcitTypeAnnotation::Union(u)) => u.name.ref_str() != "BranchJoin",
      (CalcitTypeAnnotation::Union(u1), CalcitTypeAnnotation::Union(u2)) => u1 == u2,
      (CalcitTypeAnnotation::TraitDef(t1), CalcitTypeAnnotation::TraitDef(t2)) => t1 == t2,
      (CalcitTypeAnnotation::ImplDef(i1), CalcitTypeAnnotation::ImplDef(i2)) => i1 == i2,
      (CalcitTypeAnnotation::OpenFamily(f1), CalcitTypeAnnotation::OpenFamily(f2)) => f1 == f2,
      (CalcitTypeAnnotation::Fn(f1), CalcitTypeAnnotation::Fn(f2)) => self.fn_is_subtype(f1, f2, current_ns, assumed_unions),
      (CalcitTypeAnnotation::TypeVar(v1), CalcitTypeAnnotation::TypeVar(v2)) => {
        canonical_type_var_name(v1) == canonical_type_var_name(v2)
      }
      (CalcitTypeAnnotation::TypeRef(n1, a1), CalcitTypeAnnotation::TypeRef(n2, a2)) => {
        CalcitTypeAnnotation::type_ref_names_match_symmetric(n1, n2) && sub_slice(a1, a2, assumed_unions)
      }
      (_, CalcitTypeAnnotation::Nullable(b)) => self.is_subtype_with_assumptions(actual, b, current_ns, assumed_unions),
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

    let skolemize_sig = |sig: &CalcitFnTypeAnnotation, sub: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>| {
      let mut out = substitute_fn_sig_types(sig, sub, false);
      out.generics = Arc::new(vec![]);
      out.where_bounds = Arc::new(vec![]);
      out
    };

    if !f1.generics.is_empty() && f1.generics.len() == f2.generics.len() {
      let (mut sub1, mut sub2) = (HashMap::new(), HashMap::new());
      for (idx, (g1, g2)) in f1.generics.iter().zip(f2.generics.iter()).enumerate() {
        let skolem = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#alpha_{idx}"))));
        insert_type_var_binding(&mut sub1, g1, skolem.clone());
        insert_type_var_binding(&mut sub2, g2, skolem);
      }
      let skolem_of = |generics: &[Arc<str>], name: &str| {
        let canon = canonical_type_var_name(name);
        generics
          .iter()
          .position(|g| canonical_type_var_name(g) == canon)
          .map(|idx| Arc::<str>::from(format!("#alpha_{idx}")))
      };
      let mut skolem_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>> = HashMap::new();
      for wb in f2.where_bounds.iter() {
        if let Some(sk) = skolem_of(&f2.generics, &wb.name) {
          skolem_bounds.entry(sk).or_default().extend(wb.traits.iter().cloned());
        }
      }
      for wb in f1.where_bounds.iter() {
        let Some(sk) = skolem_of(&f1.generics, &wb.name) else {
          return false;
        };
        let sk_ty = CalcitTypeAnnotation::TypeVar(sk);
        if !wb
          .traits
          .iter()
          .all(|req| self.type_implements_trait(&sk_ty, req, current_ns, &skolem_bounds))
        {
          return false;
        }
      }
      return self.fn_is_subtype(&skolemize_sig(f1, &sub1), &skolemize_sig(f2, &sub2), current_ns, assumed_unions);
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
          insert_type_var_binding(&mut bindings, g, Arc::new(CalcitTypeAnnotation::Never));
        }
      }
      let empty_bounds = HashMap::new();
      for wb in f1.where_bounds.iter() {
        if let Some(bound_ty) = bindings.get(canonical_type_var_name(&wb.name)).or_else(|| bindings.get(&wb.name))
          && !wb
            .traits
            .iter()
            .all(|req| self.type_implements_trait(bound_ty, req, current_ns, &empty_bounds))
        {
          return false;
        }
      }
      return self.fn_is_subtype(&skolemize_sig(f1, &bindings), f2, current_ns, assumed_unions);
    }

    if f1.generics.is_empty() && !f2.generics.is_empty() {
      static NEXT_SKOLEM_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
      let mut sub2 = HashMap::new();
      for g2 in f2.generics.iter() {
        let id = NEXT_SKOLEM_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        insert_type_var_binding(
          &mut sub2,
          g2,
          Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#skolem_{id}")))),
        );
      }
      return self.fn_is_subtype(f1, &skolemize_sig(f2, &sub2), current_ns, assumed_unions);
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

  pub(super) fn types_equivalent(&self, a: &CalcitTypeAnnotation, b: &CalcitTypeAnnotation, current_ns: &str) -> bool {
    self.is_subtype(a, b, current_ns) && self.is_subtype(b, a, current_ns)
  }

  /// Expected-type-guided join ($\tau_1 \sqcup_E \tau_2$) for branches (`if` / `match`).
  pub(super) fn join_types_with_expected(
    &self,
    expected: &Arc<CalcitTypeAnnotation>,
    left: &Arc<CalcitTypeAnnotation>,
    right: &Arc<CalcitTypeAnnotation>,
    current_ns: &str,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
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
  pub(super) fn join_types(
    &self,
    left: &Arc<CalcitTypeAnnotation>,
    right: &Arc<CalcitTypeAnnotation>,
    current_ns: &str,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    let (u_left, u_right) = (self.unfold_type_alias(left, current_ns), self.unfold_type_alias(right, current_ns));
    if matches!(u_left.as_ref(), CalcitTypeAnnotation::Never) {
      return Some(right.clone());
    }
    if matches!(u_right.as_ref(), CalcitTypeAnnotation::Never) {
      return Some(left.clone());
    }
    if contains_dynamic_type(&u_left) || contains_dynamic_type(&u_right) {
      return None;
    }
    if self.is_subtype(&u_left, &u_right, current_ns) {
      return Some(right.clone());
    }
    if self.is_subtype(&u_right, &u_left, current_ns) {
      return Some(left.clone());
    }
    if let Some(joined) = self.join_structural(None, &u_left, &u_right, current_ns) {
      return Some(joined);
    }
    if (u_left.is_any_struct_family() && (u_right.is_any_struct_family() || self.resolve_struct(&u_right, current_ns).is_some()))
      || (u_right.is_any_struct_family() && self.resolve_struct(&u_left, current_ns).is_some())
    {
      return Some(Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::Struct)));
    }
    if let (Some((e1, _)), Some((e2, _))) = (self.resolve_enum(&u_left, current_ns), self.resolve_enum(&u_right, current_ns))
      && CalcitTypeAnnotation::is_anonymous_enum_def(&e1)
      && CalcitTypeAnnotation::is_anonymous_enum_def(&e2)
    {
      return Some(Arc::new(CalcitTypeAnnotation::enum_type(
        crate::calcit::internal_anonymous_enum_def(),
      )));
    }
    if (u_left.is_any_fn_family() && (u_right.is_any_fn_family() || self.resolve_to_fn(&u_right, current_ns).is_some()))
      || (u_right.is_any_fn_family() && self.resolve_to_fn(&u_left, current_ns).is_some())
    {
      return Some(Arc::new(CalcitTypeAnnotation::DynFn));
    }
    match (u_left.as_ref(), u_right.as_ref()) {
      (CalcitTypeAnnotation::EnumDef(_), CalcitTypeAnnotation::EnumDef(_)) => {
        Some(Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::EnumDef)))
      }
      (CalcitTypeAnnotation::StructDef(_), CalcitTypeAnnotation::StructDef(_)) => {
        Some(Arc::new(CalcitTypeAnnotation::OpenFamily(crate::calcit::OpenTypeFamily::StructDef)))
      }
      (CalcitTypeAnnotation::Nil, other) | (other, CalcitTypeAnnotation::Nil) => {
        Some(CalcitTypeAnnotation::lift_with_nil(&Arc::new(other.clone())))
      }
      _ => None,
    }
  }

  fn join_structural(
    &self,
    u_exp: Option<&Arc<CalcitTypeAnnotation>>,
    u_left: &Arc<CalcitTypeAnnotation>,
    u_right: &Arc<CalcitTypeAnnotation>,
    current_ns: &str,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    let join_one = |exp: Option<&Arc<CalcitTypeAnnotation>>, a: &Arc<CalcitTypeAnnotation>, b: &Arc<CalcitTypeAnnotation>| match exp {
      Some(e) => self.join_types_with_expected(e, a, b, current_ns),
      None => self.join_types(a, b, current_ns),
    };
    let join_list = |exp: Option<&[Arc<CalcitTypeAnnotation>]>, a1: &[Arc<CalcitTypeAnnotation>], a2: &[Arc<CalcitTypeAnnotation>]| {
      if a1.len() != a2.len() || exp.is_some_and(|e| e.len() != a1.len()) {
        return None;
      }
      a1.iter()
        .zip(a2.iter())
        .enumerate()
        .map(|(i, (x, y))| join_one(exp.map(|e| &e[i]), x, y))
        .collect::<Option<Vec<_>>>()
        .map(Arc::new)
    };

    if let (Some((s1, a1)), Some((s2, a2))) = (self.resolve_struct(u_left, current_ns), self.resolve_struct(u_right, current_ns))
      && same_struct_identity(&s1, &s2)
    {
      let exp_args = match u_exp {
        Some(exp) => Some(
          self
            .resolve_struct(exp, current_ns)
            .filter(|(se, _)| same_struct_identity(se, &s1))?
            .1,
        ),
        None => None,
      };
      if let Some(joined_args) = join_list(exp_args.as_deref(), &a1, &a2) {
        return Some(Arc::new(CalcitTypeAnnotation::Struct(s1, joined_args)));
      }
    }
    if let (Some((e1, a1)), Some((e2, a2))) = (self.resolve_enum(u_left, current_ns), self.resolve_enum(u_right, current_ns))
      && same_enum_identity(&e1, &e2)
    {
      let exp_args = match u_exp {
        Some(exp) => Some(self.resolve_enum(exp, current_ns).filter(|(ee, _)| same_enum_identity(ee, &e1))?.1),
        None => None,
      };
      if let Some(joined_args) = join_list(exp_args.as_deref(), &a1, &a2) {
        return Some(Arc::new(CalcitTypeAnnotation::Enum(e1, joined_args)));
      }
    }

    let unwrap_exp = |extract: fn(&CalcitTypeAnnotation) -> Option<&Arc<CalcitTypeAnnotation>>| match u_exp {
      None => Some(None),
      Some(exp) => extract(exp).map(Some),
    };
    match (u_left.as_ref(), u_right.as_ref()) {
      (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b)) => {
        let e = unwrap_exp(|t| if let CalcitTypeAnnotation::List(x) = t { Some(x) } else { None })?;
        Some(Arc::new(CalcitTypeAnnotation::List(join_one(e, a, b)?)))
      }
      (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b)) => {
        let e = unwrap_exp(|t| if let CalcitTypeAnnotation::Set(x) = t { Some(x) } else { None })?;
        Some(Arc::new(CalcitTypeAnnotation::Set(join_one(e, a, b)?)))
      }
      (CalcitTypeAnnotation::Map(k1, v1), CalcitTypeAnnotation::Map(k2, v2)) => {
        let (ke, ve) = match u_exp.map(Arc::as_ref) {
          None => (None, None),
          Some(CalcitTypeAnnotation::Map(k, v)) => (Some(k), Some(v)),
          _ => return None,
        };
        Some(Arc::new(CalcitTypeAnnotation::Map(join_one(ke, k1, k2)?, join_one(ve, v1, v2)?)))
      }
      (CalcitTypeAnnotation::Tuple(t1), CalcitTypeAnnotation::Tuple(t2)) => {
        let te = match u_exp.map(Arc::as_ref) {
          None => None,
          Some(CalcitTypeAnnotation::Tuple(xs)) => Some(xs.as_slice()),
          _ => return None,
        };
        Some(Arc::new(CalcitTypeAnnotation::Tuple(join_list(te, t1, t2)?)))
      }
      (CalcitTypeAnnotation::Nullable(a), CalcitTypeAnnotation::Nullable(b)) => {
        let e = unwrap_exp(|t| if let CalcitTypeAnnotation::Nullable(x) = t { Some(x) } else { None })?;
        Some(Arc::new(CalcitTypeAnnotation::Nullable(join_one(e, a, b)?)))
      }
      (CalcitTypeAnnotation::Nullable(a), other) | (other, CalcitTypeAnnotation::Nullable(a))
        if !matches!(other, CalcitTypeAnnotation::Nil) =>
      {
        let e = unwrap_exp(|t| if let CalcitTypeAnnotation::Nullable(x) = t { Some(x) } else { None })?;
        Some(Arc::new(CalcitTypeAnnotation::Nullable(join_one(e, a, &Arc::new(other.clone()))?)))
      }
      _ => None,
    }
  }

  /// Check whether `ty` satisfies a trait obligation `expected_trait` using only `CoreLintEnv` and `CORE_STDLIB_INDEX`.
  pub(super) fn type_implements_trait(
    &self,
    ty: &CalcitTypeAnnotation,
    expected_trait: &CalcitTrait,
    current_ns: &str,
    type_var_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  ) -> bool {
    self.type_implements_trait_with_visited(ty, expected_trait, current_ns, type_var_bounds, &mut HashSet::new())
  }

  pub(super) fn type_implements_trait_with_visited(
    &self,
    raw_ty: &CalcitTypeAnnotation,
    expected_trait: &CalcitTrait,
    current_ns: &str,
    type_var_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
    visited_unions: &mut HashSet<String>,
  ) -> bool {
    let unfolded = self.unfold_raw(raw_ty, current_ns);
    let ty = unfolded.as_ref();

    if matches!(ty, CalcitTypeAnnotation::Never) {
      return true;
    }
    if let CalcitTypeAnnotation::TypeVar(var_name) = ty {
      return type_var_bounds
        .get(canonical_type_var_name(var_name))
        .or_else(|| type_var_bounds.get(var_name))
        .is_some_and(|bounds| {
          bounds
            .iter()
            .any(|b| trait_proves_trait(&self.hydrate_trait(b, current_ns), expected_trait))
        });
    }
    if let Some((union_key, members)) = self.resolve_closed_union_members(ty, current_ns) {
      if union_key.starts_with("BranchJoin:")
        && !(matches!(expected_trait.name.ref_str(), "Debug" | "Eq" | "Hash")
          && CalcitTypeAnnotation::trait_is_core_ref(expected_trait))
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
    let has_core_trait =
      |names: &[&str]| names.contains(&expected_trait.name.ref_str()) && CalcitTypeAnnotation::trait_is_core_ref(expected_trait);
    if ty.is_any_struct_family() {
      return has_core_trait(CalcitTypeAnnotation::BUILTIN_STRUCT_TRAIT_NAMES);
    }
    if ty.is_any_enum_family() {
      return has_core_trait(CalcitTypeAnnotation::BUILTIN_ENUM_TRAIT_NAMES);
    }
    if ty.is_any_fn_family() {
      return has_core_trait(builtin_primitive_traits(ty));
    }
    if let Some(t) = self.resolve_trait(ty, current_ns) {
      return trait_proves_trait(&t, expected_trait)
        || (!matches!(ty, CalcitTypeAnnotation::DynTrait(_))
          && has_core_trait(builtin_primitive_traits(&CalcitTypeAnnotation::trait_bound(t))));
    }
    if let CalcitTypeAnnotation::TraitSet(ts) = ty {
      return ts.iter().any(|t| trait_proves_trait(t, expected_trait));
    }

    let has_attached = |impls: &[Arc<crate::calcit::CalcitImpl>]| {
      impls
        .iter()
        .any(|imp| imp.origin().is_some_and(|origin| trait_proves_trait(origin, expected_trait)))
    };
    if let Some((struct_def, _)) = self.resolve_struct(ty, current_ns) {
      return has_attached(&struct_def.impls)
        || self.program_has_impl_for_nominal(expected_trait, Some(&struct_def), None)
        || has_core_trait(CalcitTypeAnnotation::BUILTIN_STRUCT_TRAIT_NAMES);
    }
    if let Some((enum_def, _)) = self.resolve_enum(ty, current_ns) {
      return has_attached(enum_def.impls())
        || self.program_has_impl_for_nominal(expected_trait, None, Some(&enum_def))
        || (matches!(
          enum_def.definition_ref().map(AsRef::as_ref),
          Some("calcit.core/Option" | "calcit.core/Result")
        ) && has_core_trait(&["Mappable"]))
        || has_core_trait(CalcitTypeAnnotation::BUILTIN_ENUM_TRAIT_NAMES);
    }
    has_core_trait(builtin_primitive_traits(ty))
  }

  pub(super) fn hydrate_trait(&self, t: &Arc<CalcitTrait>, current_ns: &str) -> Arc<CalcitTrait> {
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
    recv_ty: &CalcitTypeAnnotation,
    target_struct: Option<&Arc<CalcitStructDef>>,
    target_enum: Option<&Arc<CalcitEnumDef>>,
  ) -> bool {
    target_struct.is_some_and(|s| {
      self
        .resolve_struct(recv_ty, imp_ns)
        .is_some_and(|(rs, _)| same_struct_identity(&rs, s))
    }) || target_enum.is_some_and(|e| self.resolve_enum(recv_ty, imp_ns).is_some_and(|(re, _)| same_enum_identity(&re, e)))
  }

  pub(super) fn program_has_impl_for_nominal(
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

pub(super) fn traits_match(a: &CalcitTrait, b: &CalcitTrait) -> bool {
  match (a.definition_ref.as_deref(), b.definition_ref.as_deref()) {
    (Some(ra), Some(rb)) => ra == rb,
    _ => a.name == b.name,
  }
}

pub(super) fn trait_proves_trait(actual: &CalcitTrait, expected: &CalcitTrait) -> bool {
  traits_match(actual, expected) || actual.requires.iter().any(|req| trait_proves_trait(req, expected))
}

pub(super) fn builtin_primitive_traits(ty: &CalcitTypeAnnotation) -> &'static [&'static str] {
  match ty {
    CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::builtin_tuple_trait_names(slots),
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => &["Debug", "Eq", "Hash"],
    CalcitTypeAnnotation::Any | CalcitTypeAnnotation::BufList => {
      CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-ref-impls")
    }
    CalcitTypeAnnotation::Union(u) if u.name.ref_str() == "BranchJoin" => &[],
    CalcitTypeAnnotation::StructDef(_)
    | CalcitTypeAnnotation::EnumDef(_)
    | CalcitTypeAnnotation::TraitDef(_)
    | CalcitTypeAnnotation::ImplDef(_)
    | CalcitTypeAnnotation::TraitSet(_)
    | CalcitTypeAnnotation::Union(_) => &["Debug", "Eq", "Hash", "Compare"],
    CalcitTypeAnnotation::OpenFamily(f) if f.is_def_meta() => &["Debug", "Eq", "Hash", "Compare"],
    _ => ty
      .core_impl_list_symbol()
      .map(CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list)
      .unwrap_or(&[]),
  }
}

pub(super) fn primitive_methods_symbol(ty: &CalcitTypeAnnotation) -> Option<&'static str> {
  match ty {
    CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) => Some("&core-list-methods"),
    CalcitTypeAnnotation::Map(_, _) => Some("&core-map-methods"),
    CalcitTypeAnnotation::Set(_) => Some("&core-set-methods"),
    CalcitTypeAnnotation::String => Some("&core-string-methods"),
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => Some("&core-number-methods"),
    CalcitTypeAnnotation::Buffer => Some("&core-buffer-methods"),
    _ => None,
  }
}

pub(super) fn canonical_type_var_name(name: &str) -> &str {
  CalcitTypeAnnotation::canonical_type_var_name(name)
}

/// Recursively check whether a type annotation contains `Dynamic`.
pub fn contains_dynamic_type(ty: &CalcitTypeAnnotation) -> bool {
  ty.contains_dynamic()
}

pub(super) fn simple_fn_sig(
  generics: Vec<Arc<str>>,
  arg_types: Vec<Arc<CalcitTypeAnnotation>>,
  rest_type: Option<Arc<CalcitTypeAnnotation>>,
  return_type: Arc<CalcitTypeAnnotation>,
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

pub(super) fn has_never_type_arg(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Never => true,
    CalcitTypeAnnotation::List(i)
    | CalcitTypeAnnotation::Set(i)
    | CalcitTypeAnnotation::Ref(i, _)
    | CalcitTypeAnnotation::Nullable(i) => has_never_type_arg(i),
    CalcitTypeAnnotation::Map(k, v) => has_never_type_arg(k) || has_never_type_arg(v),
    CalcitTypeAnnotation::Tuple(xs)
    | CalcitTypeAnnotation::Struct(_, xs)
    | CalcitTypeAnnotation::Enum(_, xs)
    | CalcitTypeAnnotation::TypeRef(_, xs) => xs.iter().any(|i| has_never_type_arg(i)),
    _ => false,
  }
}

pub(super) fn is_trait_object_safe(trait_def: &CalcitTrait) -> bool {
  let has_self = |ty: &CalcitTypeAnnotation| {
    ty.any_component(|n| matches!(n, CalcitTypeAnnotation::TypeVar(name) if name.trim_start_matches('\'') == "Self"))
  };
  trait_def.method_types.iter().all(|m| {
    m.resolve_to_fn().is_some_and(|sig| {
      !sig.arg_types.is_empty() && !sig.arg_types.iter().skip(1).any(|p| has_self(p)) && !sig.rest_type.as_deref().is_some_and(has_self)
    })
  }) && trait_def.requires.iter().all(|req| is_trait_object_safe(req))
}

pub(super) fn core_option_type(inner: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  CalcitTypeAnnotation::core_option_type(inner)
}

pub(super) fn extract_core_option_payload<'a>(
  env: &CoreLintEnv<'_>,
  ty: &'a CalcitTypeAnnotation,
  current_ns: &str,
) -> Option<&'a Arc<CalcitTypeAnnotation>> {
  ty.core_option_payload().or_else(|| match ty {
    CalcitTypeAnnotation::Enum(enum_def, args) if args.len() == 1 => env
      .lookup_enum_by_name("calcit.core/Option", current_ns)
      .is_some_and(|opt_def| same_enum_identity(enum_def, &opt_def))
      .then(|| &args[0]),
    _ => None,
  })
}

pub(super) fn fn_type_from_typed_fn(func: &TypedFn) -> Arc<CalcitTypeAnnotation> {
  let rest_elem = func.rest_param.as_ref().map(|rp| match rp.ty.as_ref() {
    CalcitTypeAnnotation::List(inner) => inner.clone(),
    _ => rp.ty.clone(),
  });
  let mut id_generics = Vec::new();
  for ty in func.params.iter().map(|p| &p.ty).chain(std::iter::once(&func.return_ty)) {
    if let CalcitTypeAnnotation::TypeVar(v) = ty.as_ref()
      && (v.starts_with("__id_") || v.starts_with("__unused_"))
      && !id_generics.contains(v)
    {
      id_generics.push(v.clone());
    }
  }
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(simple_fn_sig(
    id_generics,
    func.params.iter().map(|p| p.ty.clone()).collect(),
    rest_elem,
    func.return_ty.clone(),
    HashSet::new(),
  ))))
}

pub(super) fn fn_has_static_decode_boundary(env: &CoreLintEnv<'_>, ns: &str, schema: &CalcitTypeAnnotation, f: &TypedFn) -> bool {
  env
    .resolve_to_fn(schema, ns)
    .is_some_and(|sig| sig.open_reason.0 == Some(FnOpenReason::Decode))
    && !contains_dynamic_type(&f.return_ty)
}

pub(super) fn fn_has_verified_closed_cases(env: &CoreLintEnv<'_>, ns: &str, schema: &CalcitTypeAnnotation) -> bool {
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

pub(super) fn collect_free_type_var_names(ty: &CalcitTypeAnnotation, out: &mut HashSet<String>) {
  ty.walk_components(&mut |node| {
    if let CalcitTypeAnnotation::TypeVar(v) = node {
      out.insert(canonical_type_var_name(v).to_owned());
    }
    true
  });
}

pub(super) fn specialize_trait_method_sig(
  method_sig: &CalcitFnTypeAnnotation,
  recv_ty: &Arc<CalcitTypeAnnotation>,
) -> CalcitFnTypeAnnotation {
  let mut self_sub = HashMap::new();
  insert_type_var_binding(&mut self_sub, &Arc::from("Self"), recv_ty.clone());
  let bound_recv = match method_sig.arg_types.first().map(AsRef::as_ref) {
    Some(CalcitTypeAnnotation::TypeVar(recv_tv)) => {
      insert_type_var_binding(&mut self_sub, recv_tv, recv_ty.clone());
      Some(canonical_type_var_name(recv_tv).to_owned())
    }
    _ => None,
  };
  let mut out = substitute_fn_sig_types(method_sig, &self_sub, false);
  if let Some(canon) = bound_recv.as_deref() {
    out.generics = Arc::new(
      method_sig
        .generics
        .iter()
        .filter(|g| canonical_type_var_name(g) != canon)
        .cloned()
        .collect(),
    );
    out.where_bounds = Arc::new(
      method_sig
        .where_bounds
        .iter()
        .filter(|wb| canonical_type_var_name(&wb.name) != canon)
        .cloned()
        .collect(),
    );
  }
  out
}
