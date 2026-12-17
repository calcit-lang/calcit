//! Subtyping, type equivalence, join lattice, trait implementation evidence,
//! and nominal/trait identity helpers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cirru_edn::EdnTag;

use crate::calcit::{
  Calcit, CalcitEnumDef, CalcitFnTypeAnnotation, CalcitStructDef, CalcitTrait, CalcitTypeAnnotation, FnOpenReason, SchemaKind,
};
use crate::typed_ir::TypedFn;

use super::env::CoreLintEnv;
use super::generics::{bind_generic_vars, build_type_var_subst, insert_type_var_binding, subst_opt, substitute_fn_sig_types};
use super::stdlib::CORE_STDLIB_INDEX;

impl<'a> CoreLintEnv<'a> {
  // -------------------------------------------------------------------------
  // Subtyping, Equivalence & Join Lattice
  // -------------------------------------------------------------------------

  pub(super) fn is_subtype(&self, actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation, current_ns: &str) -> bool {
    let mut assumed_unions = HashSet::new();
    self.is_subtype_with_assumptions(actual, expected, current_ns, &mut assumed_unions)
  }

  pub(super) fn is_subtype_with_assumptions(
    &self,
    raw_actual: &CalcitTypeAnnotation,
    raw_expected: &CalcitTypeAnnotation,
    current_ns: &str,
    assumed_unions: &mut HashSet<(String, String)>,
  ) -> bool {
    let unfolded_actual = self.unfold_raw(raw_actual, current_ns);
    let unfolded_expected = self.unfold_raw(raw_expected, current_ns);
    // A trait descriptor value (`Custom(Calcit::Trait)`) denotes the same type as `Trait(t)`.
    let as_trait_ty = |ty: Arc<CalcitTypeAnnotation>| match ty.as_ref() {
      CalcitTypeAnnotation::Custom(c) => match c.as_ref() {
        Calcit::Trait(t) => Arc::new(CalcitTypeAnnotation::trait_bound(t.clone())),
        _ => ty,
      },
      _ => ty,
    };
    let unfolded_actual = as_trait_ty(unfolded_actual);
    let unfolded_expected = as_trait_ty(unfolded_expected);
    let actual = unfolded_actual.as_ref();
    let expected = unfolded_expected.as_ref();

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

    if let (CalcitTypeAnnotation::Custom(c1), CalcitTypeAnnotation::Custom(c2)) = (actual, expected)
      && (c1 == c2
        || (matches!(c1.as_ref(), Calcit::UnionDef(u) if u.name.ref_str() != "BranchJoin")
          && matches!(c2.as_ref(), Calcit::Tag(t) if t.ref_str() == "union-def")))
    {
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
    if expected.is_any_struct_family() && (actual.is_any_struct_family() || self.resolve_struct(actual, current_ns).is_some()) {
      return true;
    }
    if expected.is_any_enum_family() && (actual.is_any_enum_family() || self.resolve_enum(actual, current_ns).is_some()) {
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
      if expected_def.variants().iter().all(|expected_variant| {
        actual_def
          .find_variant_by_name(expected_variant.tag.ref_str())
          .is_some_and(|actual_variant| {
            let (exp_ps, act_ps) = (expected_variant.payload_types(), actual_variant.payload_types());
            exp_ps.len() == act_ps.len()
              && exp_ps.iter().zip(act_ps.iter()).all(|(exp_pt, act_pt)| {
                let act_sub = subst_opt(act_pt, &actual_subst);
                self.is_subtype_with_assumptions(&act_sub, exp_pt, current_ns, assumed_unions)
              })
          })
      }) {
        return true;
      }
    }
    if expected.is_any_fn_family() && (actual.is_any_fn_family() || self.resolve_to_fn(actual, current_ns).is_some()) {
      return true;
    }

    let sub_slice = |a1: &[Arc<CalcitTypeAnnotation>], a2: &[Arc<CalcitTypeAnnotation>], assumed: &mut HashSet<(String, String)>| {
      a1.len() == a2.len()
        && a1
          .iter()
          .zip(a2.iter())
          .all(|(x, y)| self.is_subtype_with_assumptions(x, y, current_ns, assumed))
    };
    let check_generic_args = |empty_generics: bool,
                              a1: &[Arc<CalcitTypeAnnotation>],
                              a2: &[Arc<CalcitTypeAnnotation>],
                              assumed: &mut HashSet<(String, String)>| {
      if empty_generics {
        a1.is_empty() && a2.is_empty()
      } else {
        sub_slice(a1, a2, assumed)
      }
    };

    // Nominal Struct comparison (covers `Struct` and `TypeRef`).
    if let (Some((s1, a1)), Some((s2, a2))) = (self.resolve_struct(actual, current_ns), self.resolve_struct(expected, current_ns)) {
      return same_struct_identity(&s1, &s2)
        && check_generic_args(s1.generics.is_empty() && s2.generics.is_empty(), &a1, &a2, assumed_unions);
    }

    // Nominal Enum comparison (covers `Enum` and `TypeRef`).
    if let (Some((e1, a1)), Some((e2, a2))) = (self.resolve_enum(actual, current_ns), self.resolve_enum(expected, current_ns)) {
      return same_enum_identity(&e1, &e2)
        && check_generic_args(e1.generics().is_empty() && e2.generics().is_empty(), &a1, &a2, assumed_unions);
    }

    // Nominal/external-object Trait comparison (covers `Trait`, `DynTrait`, and `TypeRef`).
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
      (CalcitTypeAnnotation::Tuple(items1), CalcitTypeAnnotation::Tuple(items2)) => sub_slice(items1, items2, assumed_unions),
      (CalcitTypeAnnotation::Tuple(items), CalcitTypeAnnotation::List(elem)) => items
        .iter()
        .all(|item| self.is_subtype_with_assumptions(item, elem, current_ns, assumed_unions)),
      (CalcitTypeAnnotation::Ref(a, _), CalcitTypeAnnotation::Ref(b, _)) => {
        self.is_subtype_with_assumptions(a, b, current_ns, assumed_unions)
          && self.is_subtype_with_assumptions(b, a, current_ns, assumed_unions)
      }
      (CalcitTypeAnnotation::StructDef(s1), CalcitTypeAnnotation::StructDef(s2)) => same_struct_identity(s1, s2),
      (CalcitTypeAnnotation::EnumDef(e1), CalcitTypeAnnotation::EnumDef(e2)) => same_enum_identity(e1, e2),
      (CalcitTypeAnnotation::Tag, CalcitTypeAnnotation::Custom(c)) => {
        matches!(c.as_ref(), Calcit::Tag(t) if t.ref_str() == "union-def")
          || matches!(c.as_ref(), Calcit::UnionDef(u) if u.name.ref_str() != "BranchJoin")
      }
      (CalcitTypeAnnotation::Custom(c1), CalcitTypeAnnotation::Custom(c2)) => c1 == c2,
      (CalcitTypeAnnotation::Fn(f1), CalcitTypeAnnotation::Fn(f2)) => self.fn_is_subtype(f1, f2, current_ns, assumed_unions),
      (CalcitTypeAnnotation::TypeVar(v1), CalcitTypeAnnotation::TypeVar(v2)) => {
        canonical_type_var_name(v1) == canonical_type_var_name(v2)
      }
      (CalcitTypeAnnotation::TypeRef(n1, args1), CalcitTypeAnnotation::TypeRef(n2, args2)) => {
        CalcitTypeAnnotation::type_ref_names_match_symmetric(n1, n2) && sub_slice(args1, args2, assumed_unions)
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
    // 0. Overloaded `:cases` intersection subtyping: `(C1 & ... & Cn) <: B` iff some `Ci <: B`.
    if !f1.cases.is_empty() {
      if !f2.cases.is_empty() {
        return f2
          .cases
          .iter()
          .all(|c2| f1.cases.iter().any(|c1| self.fn_is_subtype(c1, c2, current_ns, assumed_unions)));
      }
      return f1.cases.iter().any(|c1| self.fn_is_subtype(c1, f2, current_ns, assumed_unions));
    }

    let skolemize_sig = |sig: &CalcitFnTypeAnnotation, sub: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>| {
      let mut out = substitute_fn_sig_types(sig, sub, false);
      out.generics = Arc::new(vec![]);
      out.where_bounds = Arc::new(vec![]);
      out
    };

    // 1. Alpha-equivalence of two generic `Fn` types (`fn<'T>('T) -> 'T` vs `fn<'V>('V) -> 'V`).
    if !f1.generics.is_empty() && f1.generics.len() == f2.generics.len() {
      let (mut sub1, mut sub2) = (HashMap::new(), HashMap::new());
      for (idx, (g1, g2)) in f1.generics.iter().zip(f2.generics.iter()).enumerate() {
        let skolem = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#alpha_{idx}"))));
        insert_type_var_binding(&mut sub1, g1, skolem.clone());
        insert_type_var_binding(&mut sub2, g2, skolem);
      }
      // Every `:where` obligation of the actual function must follow from the bounds the
      // expected function promises for the same skolemized variable.
      let skolem_of = |generics: &[Arc<str>], name: &str| {
        let canon = canonical_type_var_name(name);
        generics
          .iter()
          .position(|g| canonical_type_var_name(g) == canon)
          .map(|idx| Arc::<str>::from(format!("#alpha_{idx}")))
      };
      let mut skolem_bounds: HashMap<Arc<str>, Vec<Arc<CalcitTrait>>> = HashMap::new();
      for wb in f2.where_bounds.iter() {
        if let Some(skolem) = skolem_of(&f2.generics, &wb.name) {
          skolem_bounds.entry(skolem).or_default().extend(wb.traits.iter().cloned());
        }
      }
      for wb in f1.where_bounds.iter() {
        let Some(skolem) = skolem_of(&f1.generics, &wb.name) else {
          return false;
        };
        let skolem_ty = CalcitTypeAnnotation::TypeVar(skolem);
        if !wb
          .traits
          .iter()
          .all(|req| self.type_implements_trait(&skolem_ty, req, current_ns, &skolem_bounds))
        {
          return false;
        }
      }
      return self.fn_is_subtype(&skolemize_sig(f1, &sub1), &skolemize_sig(f2, &sub2), current_ns, assumed_unions);
    }

    // 2. Polymorphic `Fn` instantiating a monomorphic `Fn` expectation (e.g. `identity` or `println` passed as a callback).
    if !f1.generics.is_empty() && f2.generics.is_empty() {
      let generics = f1.generics.as_slice();
      let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
      for (idx, expected_param) in f2.arg_types.iter().enumerate() {
        if let Some(actual_tmpl) = f1.arg_types.get(idx).or(f1.rest_type.as_ref())
          && !bind_generic_vars(self, actual_tmpl, expected_param, generics, &mut bindings, current_ns)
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
        let canon = canonical_type_var_name(&wb.name);
        if let Some(bound_ty) = bindings.get(canon).or_else(|| bindings.get(&wb.name))
          && !wb
            .traits
            .iter()
            .all(|req| self.type_implements_trait(bound_ty, req, current_ns, &empty_bounds))
        {
          return false;
        }
      }
      let mut inst = substitute_fn_sig_types(f1, &bindings, false);
      inst.generics = Arc::new(vec![]);
      return self.fn_is_subtype(&inst, f2, current_ns, assumed_unions);
    }

    if f1.generics.is_empty() && !f2.generics.is_empty() {
      // `A <: ∀T. B` iff `A <: B[T := #skolem]` for fresh skolem variables not free in `A`.
      static NEXT_SKOLEM_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
      let mut sub2 = HashMap::new();
      for g2 in f2.generics.iter() {
        let skolem_id = NEXT_SKOLEM_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        insert_type_var_binding(
          &mut sub2,
          g2,
          Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#skolem_{skolem_id}")))),
        );
      }
      return self.fn_is_subtype(f1, &skolemize_sig(f2, &sub2), current_ns, assumed_unions);
    }

    // Arity follows the callable's runtime arity, so a function with optional trailing
    // parameters (e.g. `trim`) may stand in for a shorter callback contract.
    let actual_arity = f1.call_arity();
    let expected_arity = f2.call_arity();
    let arity_ok = actual_arity.min <= expected_arity.min
      && match (actual_arity.max, expected_arity.max) {
        (None, _) => true,
        (Some(a_max), Some(e_max)) => e_max <= a_max,
        (Some(_), None) => false,
      };
    if !arity_ok {
      return false;
    }
    let max_fixed = f1.arg_types.len().max(f2.arg_types.len());
    for idx in 0..max_fixed {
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
      (_, None) | (None, Some(_)) => true,
      (Some(r1), Some(r2)) => self.is_subtype_with_assumptions(r2, r1, current_ns, assumed_unions),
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
    let u_exp = self.unfold_type_alias(expected, current_ns);
    let u_left = self.unfold_type_alias(left, current_ns);
    let u_right = self.unfold_type_alias(right, current_ns);
    self.join_structural(Some(&u_exp), &u_left, &u_right, current_ns)
  }

  /// Least Upper Bound ($\tau_1 \sqcup \tau_2$) in the Typed Core subtyping lattice.
  pub(super) fn join_types(
    &self,
    left: &Arc<CalcitTypeAnnotation>,
    right: &Arc<CalcitTypeAnnotation>,
    current_ns: &str,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    let u_left = self.unfold_type_alias(left, current_ns);
    let u_right = self.unfold_type_alias(right, current_ns);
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
      return Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("struct"))))));
    }
    if self
      .resolve_enum(&u_left, current_ns)
      .is_some_and(|(e, _)| CalcitTypeAnnotation::is_anonymous_enum_def(&e))
      && self
        .resolve_enum(&u_right, current_ns)
        .is_some_and(|(e, _)| CalcitTypeAnnotation::is_anonymous_enum_def(&e))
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
      (CalcitTypeAnnotation::EnumDef(_), CalcitTypeAnnotation::EnumDef(_)) => Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(
        Calcit::Tag(EdnTag::new("enum-def")),
      )))),
      (CalcitTypeAnnotation::StructDef(_), CalcitTypeAnnotation::StructDef(_)) => Some(Arc::new(CalcitTypeAnnotation::Custom(
        Arc::new(Calcit::Tag(EdnTag::new("struct-def"))),
      ))),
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
    let join_list = |exp: Option<&[Arc<CalcitTypeAnnotation>]>,
                     a1: &[Arc<CalcitTypeAnnotation>],
                     a2: &[Arc<CalcitTypeAnnotation>]|
     -> Option<Arc<Vec<Arc<CalcitTypeAnnotation>>>> {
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
          Some(CalcitTypeAnnotation::Map(ke, ve)) => (Some(ke), Some(ve)),
          Some(_) => return None,
        };
        Some(Arc::new(CalcitTypeAnnotation::Map(join_one(ke, k1, k2)?, join_one(ve, v1, v2)?)))
      }
      (CalcitTypeAnnotation::Tuple(t1), CalcitTypeAnnotation::Tuple(t2)) => {
        let te = match u_exp.map(Arc::as_ref) {
          None => None,
          Some(CalcitTypeAnnotation::Tuple(items)) => Some(items.as_slice()),
          Some(_) => return None,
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

  /// Check whether `ty` satisfies a trait obligation `expected_trait` using only
  /// `CoreLintEnv` and `CORE_STDLIB_INDEX`.
  pub(super) fn type_implements_trait(
    &self,
    ty: &CalcitTypeAnnotation,
    expected_trait: &CalcitTrait,
    current_ns: &str,
    type_var_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  ) -> bool {
    let mut visited_unions = HashSet::new();
    self.type_implements_trait_with_visited(ty, expected_trait, current_ns, type_var_bounds, &mut visited_unions)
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
      let canon = canonical_type_var_name(var_name);
      // Schema `:where` bounds may hold name-only trait stubs; use the full definition so
      // supertrait requirements (`Greeting` requires `Labeled`) are visible.
      return type_var_bounds
        .get(canon)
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

    let has_attached_impl = |impls: &[Arc<crate::calcit::CalcitImpl>]| {
      impls
        .iter()
        .any(|imp| imp.origin().is_some_and(|origin| trait_proves_trait(origin, expected_trait)))
    };

    if let Some((struct_def, _)) = self.resolve_struct(ty, current_ns) {
      return has_attached_impl(&struct_def.impls)
        || self.program_has_impl_for_nominal(expected_trait, Some(&struct_def), None)
        || has_core_trait(CalcitTypeAnnotation::BUILTIN_STRUCT_TRAIT_NAMES);
    }

    if let Some((enum_def, _)) = self.resolve_enum(ty, current_ns) {
      if has_attached_impl(enum_def.impls())
        || self.program_has_impl_for_nominal(expected_trait, None, Some(&enum_def))
        || (matches!(
          enum_def.definition_ref().map(AsRef::as_ref),
          Some("calcit.core/Option" | "calcit.core/Result")
        ) && has_core_trait(&["Mappable"]))
      {
        return true;
      }
      return has_core_trait(CalcitTypeAnnotation::BUILTIN_ENUM_TRAIT_NAMES);
    }

    has_core_trait(builtin_primitive_traits(ty))
  }

  /// Resolve a (possibly name-only) trait reference to its full registered definition.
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
        && imp.methods.iter().any(|(_, method_expr)| {
          method_expr
            .ty
            .resolve_to_fn()
            .and_then(|sig| sig.arg_types.first().cloned())
            .is_some_and(|recv_ty| self.impl_method_matches_nominal(imp_ns, &recv_ty, target_struct, target_enum))
        })
    })
  }
}

// ---------------------------------------------------------------------------
// Nominal & Trait Identity Helpers
// ---------------------------------------------------------------------------

pub(super) fn same_struct_identity(a: &Arc<CalcitStructDef>, b: &Arc<CalcitStructDef>) -> bool {
  if Arc::ptr_eq(a, b) {
    return true;
  }
  match (&a.definition_ref, &b.definition_ref) {
    (Some(ra), Some(rb)) => ra == rb && a.name == b.name && a.fields == b.fields,
    _ => a.name == b.name && a.fields == b.fields && a.generics.len() == b.generics.len(),
  }
}

pub(super) fn same_enum_identity(a: &Arc<CalcitEnumDef>, b: &Arc<CalcitEnumDef>) -> bool {
  if Arc::ptr_eq(a, b) {
    return true;
  }
  match (a.definition_ref(), b.definition_ref()) {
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
  if traits_match(actual, expected) {
    return true;
  }
  actual.requires.iter().any(|req| trait_proves_trait(req, expected))
}

pub(super) fn builtin_primitive_traits(ty: &CalcitTypeAnnotation) -> &'static [&'static str] {
  let impl_sym = match ty {
    CalcitTypeAnnotation::List(_) => "&core-list-impls",
    CalcitTypeAnnotation::Tuple(slots) => return CalcitTypeAnnotation::builtin_tuple_trait_names(slots),
    CalcitTypeAnnotation::Map(_, _) => "&core-map-impls",
    CalcitTypeAnnotation::Set(_) => "&core-set-impls",
    CalcitTypeAnnotation::String => "&core-string-impls",
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => "&core-number-impls",
    CalcitTypeAnnotation::Bool | CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Symbol => "&core-text-scalar-impls",
    CalcitTypeAnnotation::Unit | CalcitTypeAnnotation::Nil => "&core-scalar-impls",
    CalcitTypeAnnotation::Buffer => "&core-buffer-impls",
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => return &["Debug", "Eq", "Hash"],
    CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Ref(_, _) | CalcitTypeAnnotation::BufList => "&core-ref-impls",
    CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::EnumDef(_) | CalcitTypeAnnotation::TraitSet(_) => {
      return &["Debug", "Eq", "Hash", "Compare"];
    }
    CalcitTypeAnnotation::Custom(c)
      if matches!(
        c.as_ref(),
        Calcit::Tag(t) if matches!(t.ref_str(), "struct-def" | "enum-def" | "trait" | "impl" | "union-def")
      ) || matches!(c.as_ref(), Calcit::Impl(_))
        || matches!(c.as_ref(), Calcit::UnionDef(u) if u.name.ref_str() != "BranchJoin") =>
    {
      return &["Debug", "Eq", "Hash", "Compare"];
    }
    _ => return &[],
  };
  CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list(impl_sym)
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
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner) => has_never_type_arg(inner),
    CalcitTypeAnnotation::Map(k, v) => has_never_type_arg(k) || has_never_type_arg(v),
    CalcitTypeAnnotation::Tuple(items)
    | CalcitTypeAnnotation::Struct(_, items)
    | CalcitTypeAnnotation::Enum(_, items)
    | CalcitTypeAnnotation::TypeRef(_, items) => items.iter().any(|i| has_never_type_arg(i)),
    _ => false,
  }
}

/// Object-safe traits place `Self` only in receiver position (parameter 0) and
/// never mention `Self` in extra parameter slots.
pub(super) fn is_trait_object_safe(trait_def: &CalcitTrait) -> bool {
  trait_def.method_types.iter().all(|method_ty| {
    method_ty.resolve_to_fn().is_some_and(|sig| {
      !sig.arg_types.is_empty()
        && !sig.arg_types.iter().skip(1).any(|p| mentions_self_type_var(p))
        && !sig.rest_type.as_deref().is_some_and(mentions_self_type_var)
    })
  }) && trait_def.requires.iter().all(|req| is_trait_object_safe(req))
}

pub(super) fn mentions_self_type_var(ty: &CalcitTypeAnnotation) -> bool {
  ty.any_component(|node| matches!(node, CalcitTypeAnnotation::TypeVar(name) if name.trim_start_matches('\'') == "Self"))
}

pub(super) fn core_option_type(inner: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  CalcitTypeAnnotation::core_option_type(inner)
}

pub(super) fn extract_core_option_payload<'a>(
  env: &CoreLintEnv<'_>,
  ty: &'a CalcitTypeAnnotation,
  current_ns: &str,
) -> Option<&'a Arc<CalcitTypeAnnotation>> {
  if let Some(payload) = ty.core_option_payload() {
    return Some(payload);
  }
  match ty {
    CalcitTypeAnnotation::Enum(enum_def, args) if args.len() == 1 => env
      .lookup_enum_by_name("calcit.core/Option", current_ns)
      .is_some_and(|opt_def| same_enum_identity(enum_def, &opt_def))
      .then(|| &args[0]),
    _ => None,
  }
}

pub(super) fn fn_type_from_typed_fn(func: &TypedFn) -> Arc<CalcitTypeAnnotation> {
  let rest_elem = func.rest_param.as_ref().map(|rp| match rp.ty.as_ref() {
    CalcitTypeAnnotation::List(inner) => inner.clone(),
    _ => rp.ty.clone(),
  });
  let mut id_generics = Vec::new();
  let mut collect_ids = |ty: &CalcitTypeAnnotation| {
    if let CalcitTypeAnnotation::TypeVar(v) = ty
      && (v.starts_with("__id_") || v.starts_with("__unused_"))
      && !id_generics.contains(v)
    {
      id_generics.push(v.clone());
    }
  };
  for p in &func.params {
    collect_ids(&p.ty);
  }
  collect_ids(&func.return_ty);
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(simple_fn_sig(
    id_generics,
    func.params.iter().map(|p| p.ty.clone()).collect(),
    rest_elem,
    func.return_ty.clone(),
    HashSet::new(),
  ))))
}

pub(super) fn fn_has_static_decode_boundary(env: &CoreLintEnv<'_>, ns: &str, schema: &CalcitTypeAnnotation, f: &TypedFn) -> bool {
  let has_decode_open = env
    .resolve_to_fn(schema, ns)
    .is_some_and(|sig| sig.open_reason.0 == Some(FnOpenReason::Decode));
  has_decode_open && !contains_dynamic_type(&f.return_ty)
}

pub(super) fn fn_has_verified_closed_cases(env: &CoreLintEnv<'_>, ns: &str, schema: &CalcitTypeAnnotation) -> bool {
  env.resolve_to_fn(schema, ns).is_some_and(|sig| {
    !sig.cases.is_empty()
      && sig.cases.iter().all(|c| {
        !c.arg_types.iter().any(|t| contains_dynamic_type(t))
          && !c.rest_type.as_ref().is_some_and(|t| contains_dynamic_type(t))
          && !contains_dynamic_type(&c.return_type)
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
  let mut self_sub: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  insert_type_var_binding(&mut self_sub, &Arc::from("Self"), recv_ty.clone());
  let bound_recv_canon = match method_sig.arg_types.first().map(AsRef::as_ref) {
    Some(CalcitTypeAnnotation::TypeVar(recv_tv)) => {
      insert_type_var_binding(&mut self_sub, recv_tv, recv_ty.clone());
      Some(canonical_type_var_name(recv_tv).to_owned())
    }
    _ => None,
  };
  let mut out = substitute_fn_sig_types(method_sig, &self_sub, false);
  if let Some(canon) = bound_recv_canon.as_deref() {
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
