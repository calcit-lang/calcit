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
use super::generics::{bind_generic_vars, build_enum_type_var_subst, substitute_enum_slot_ty};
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
        Calcit::Trait(t) => Arc::new(CalcitTypeAnnotation::Trait(t.clone())),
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
    if let (CalcitTypeAnnotation::AssocType(ab, aa), CalcitTypeAnnotation::AssocType(eb, ea)) = (actual, expected) {
      let a_proj = CalcitTypeAnnotation::project_associated_type(ab.clone(), aa.clone());
      let e_proj = CalcitTypeAnnotation::project_associated_type(eb.clone(), ea.clone());
      if a_proj.as_ref() != actual || e_proj.as_ref() != expected {
        return self.is_subtype_with_assumptions(&a_proj, &e_proj, current_ns, assumed_unions);
      }
      return aa == ea && self.is_subtype_with_assumptions(ab, eb, current_ns, assumed_unions);
    }
    if let CalcitTypeAnnotation::AssocType(ab, aa) = actual {
      let projected = CalcitTypeAnnotation::project_associated_type(ab.clone(), aa.clone());
      if projected.as_ref() != actual {
        return self.is_subtype_with_assumptions(&projected, expected, current_ns, assumed_unions);
      }
    }
    if let CalcitTypeAnnotation::AssocType(eb, ea) = expected {
      let projected = CalcitTypeAnnotation::project_associated_type(eb.clone(), ea.clone());
      if projected.as_ref() != expected {
        return self.is_subtype_with_assumptions(actual, &projected, current_ns, assumed_unions);
      }
    }
    if contains_dynamic_shallow(actual) || contains_dynamic_shallow(expected) {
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
    let actual_union = self.resolve_closed_union_members(actual, current_ns);
    let expected_union = self.resolve_closed_union_members(expected, current_ns);
    match (actual_union, expected_union) {
      (Some((u1_key, u1_members)), Some((u2_key, _))) => {
        if u1_key == u2_key && !u1_key.starts_with("BranchJoin:") && !u2_key.starts_with("BranchJoin:") {
          return true;
        }
        let pair = (u1_key, u2_key);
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
      (Some((u1_key, u1_members)), None) => {
        // Recursive unions can cycle back to the same `(union, non-union)` pair
        // through wrappers such as `Nullable(OtherRecursiveUnion)` (e.g.
        // `SceneStateNode <: JsNullish<StateValue>` where `StateValue` contains
        // `Map<K, JsNullish<StateValue>>`). Guard coinductively just like
        // union-to-union subtyping.
        let pair = (
          u1_key,
          format!("ty:{}", self.structural_type_identity_key(&unfolded_expected, current_ns)),
        );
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
      (None, None) => {}
    }

    // Closed family headers (`AnyStruct`, `AnyEnum`, `AnyFn`).
    if is_any_struct_type(expected) && (is_any_struct_type(actual) || self.resolve_struct(actual, current_ns).is_some()) {
      return true;
    }
    if is_any_enum_type(expected) && (is_any_enum_type(actual) || self.resolve_enum(actual, current_ns).is_some()) {
      return true;
    }
    if let CalcitTypeAnnotation::Enum(expected_def, expected_args) = expected
      && expected_args.is_empty()
      && is_anonymous_enum_def(expected_def)
      && !expected_def.variants().is_empty()
      && let Some((actual_def, actual_args)) = self.resolve_enum(actual, current_ns)
      && !is_anonymous_enum_def(&actual_def)
    {
      let actual_subst = build_enum_type_var_subst(&actual_def, &actual_args);
      if expected_def.variants().iter().all(|expected_variant| {
        actual_def
          .find_variant_by_name(expected_variant.tag.ref_str())
          .is_some_and(|actual_variant| {
            let expected_payloads = expected_variant.payload_types();
            let actual_payloads = actual_variant.payload_types();
            expected_payloads.len() == actual_payloads.len()
              && expected_payloads.iter().zip(actual_payloads.iter()).all(|(exp_pt, act_pt)| {
                let act_sub = substitute_enum_slot_ty(act_pt, &actual_subst);
                self.is_subtype_with_assumptions(&act_sub, exp_pt, current_ns, assumed_unions)
              })
          })
      }) {
        return true;
      }
    }
    if is_any_fn_type(expected) && (is_any_fn_type(actual) || self.resolve_to_fn(actual, current_ns).is_some()) {
      return true;
    }

    // Nominal Struct comparison (covers `Struct` and `TypeRef`).
    if let (Some((s1, a1)), Some((s2, a2))) = (self.resolve_struct(actual, current_ns), self.resolve_struct(expected, current_ns)) {
      if !same_struct_identity(&s1, &s2) {
        return false;
      }
      if s1.generics.is_empty() && s2.generics.is_empty() {
        return a1.is_empty() && a2.is_empty();
      }
      return a1.len() == a2.len()
        && a1
          .iter()
          .zip(a2.iter())
          .all(|(x, y)| self.is_subtype_with_assumptions(x, y, current_ns, assumed_unions));
    }

    // Nominal Enum comparison (covers `Enum` and `TypeRef`).
    if let (Some((e1, a1)), Some((e2, a2))) = (self.resolve_enum(actual, current_ns), self.resolve_enum(expected, current_ns)) {
      if !same_enum_identity(&e1, &e2) {
        return false;
      }
      if e1.generics().is_empty() && e2.generics().is_empty() {
        return a1.is_empty() && a2.is_empty();
      }
      return a1.len() == a2.len()
        && a1
          .iter()
          .zip(a2.iter())
          .all(|(x, y)| self.is_subtype_with_assumptions(x, y, current_ns, assumed_unions));
    }

    // Nominal/external-object Trait comparison (covers `Trait`, `DynTrait`, and `TypeRef`).
    if let (Some(t1), Some(t2)) = (self.resolve_trait(actual, current_ns), self.resolve_trait(expected, current_ns)) {
      let d1 = matches!(actual, CalcitTypeAnnotation::DynTrait(_));
      let d2 = matches!(expected, CalcitTypeAnnotation::DynTrait(_));
      if d1 == d2 {
        return trait_proves_trait(&t1, &t2);
      }
    }

    if let Some(result) = actual.leaf_subtype_relation(expected) {
      return result;
    }

    match (actual, expected) {
      (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b))
      | (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b))
      | (CalcitTypeAnnotation::Variadic(a), CalcitTypeAnnotation::Variadic(b)) => {
        self.is_subtype_with_assumptions(a, b, current_ns, assumed_unions)
      }
      (CalcitTypeAnnotation::Nullable(a, _), CalcitTypeAnnotation::Nullable(b, _)) => {
        // The origin (declared vs inferred) is provenance metadata; both denote `T | nil`.
        self.is_subtype_with_assumptions(a, b, current_ns, assumed_unions)
      }
      (CalcitTypeAnnotation::Map(k1, v1), CalcitTypeAnnotation::Map(k2, v2)) => {
        self.is_subtype_with_assumptions(k1, k2, current_ns, assumed_unions)
          && self.is_subtype_with_assumptions(v1, v2, current_ns, assumed_unions)
      }
      (CalcitTypeAnnotation::Tuple(items1), CalcitTypeAnnotation::Tuple(items2)) => {
        items1.len() == items2.len()
          && items1
            .iter()
            .zip(items2.iter())
            .all(|(x, y)| self.is_subtype_with_assumptions(x, y, current_ns, assumed_unions))
      }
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
        type_ref_names_match(n1, n2)
          && args1.len() == args2.len()
          && args1
            .iter()
            .zip(args2.iter())
            .all(|(x, y)| self.is_subtype_with_assumptions(x, y, current_ns, assumed_unions))
      }
      (_, CalcitTypeAnnotation::Nullable(b, _)) => self.is_subtype_with_assumptions(actual, b, current_ns, assumed_unions),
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

    // 1. Alpha-equivalence of two generic `Fn` types (`fn<'T>('T) -> 'T` vs `fn<'V>('V) -> 'V`).
    if !f1.generics.is_empty() && f1.generics.len() == f2.generics.len() {
      let mut sub1 = HashMap::new();
      let mut sub2 = HashMap::new();
      for (idx, (g1, g2)) in f1.generics.iter().zip(f2.generics.iter()).enumerate() {
        let skolem = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#alpha_{idx}"))));
        let b1 = canonical_type_var_name(g1);
        sub1.insert(g1.clone(), skolem.clone());
        sub1.insert(Arc::from(b1), skolem.clone());
        sub1.insert(Arc::from(format!("'{b1}")), skolem.clone());
        let b2 = canonical_type_var_name(g2);
        sub2.insert(g2.clone(), skolem.clone());
        sub2.insert(Arc::from(b2), skolem.clone());
        sub2.insert(Arc::from(format!("'{b2}")), skolem);
      }
      let mut r1 = f1.clone();
      r1.generics = Arc::new(vec![]);
      r1.arg_types = f1.arg_types.iter().map(|a| a.substitute_type_vars(&sub1)).collect();
      r1.rest_type = f1.rest_type.as_ref().map(|r| r.substitute_type_vars(&sub1));
      r1.return_type = f1.return_type.substitute_type_vars(&sub1);
      let mut r2 = f2.clone();
      r2.generics = Arc::new(vec![]);
      r2.arg_types = f2.arg_types.iter().map(|a| a.substitute_type_vars(&sub2)).collect();
      r2.rest_type = f2.rest_type.as_ref().map(|r| r.substitute_type_vars(&sub2));
      r2.return_type = f2.return_type.substitute_type_vars(&sub2);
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
      r1.where_bounds = Arc::new(vec![]);
      r2.where_bounds = Arc::new(vec![]);
      return self.fn_is_subtype(&r1, &r2, current_ns, assumed_unions);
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
        bindings
          .entry(Arc::from(bare))
          .or_insert_with(|| Arc::new(CalcitTypeAnnotation::Never));
        bindings
          .entry(Arc::from(format!("'{bare}")))
          .or_insert_with(|| Arc::new(CalcitTypeAnnotation::Never));
      }
      let empty_bounds = HashMap::new();
      for wb in f1.where_bounds.iter() {
        let canon = canonical_type_var_name(&wb.name);
        if let Some(bound_ty) = bindings.get(canon).or_else(|| bindings.get(&wb.name)) {
          for req in wb.traits.iter() {
            if !self.type_implements_trait(bound_ty, req, current_ns, &empty_bounds) {
              return false;
            }
          }
        }
      }
      let mut inst = f1.clone();
      inst.generics = Arc::new(vec![]);
      inst.arg_types = f1.arg_types.iter().map(|a| a.substitute_type_vars(&bindings)).collect();
      inst.rest_type = f1.rest_type.as_ref().map(|r| r.substitute_type_vars(&bindings));
      inst.return_type = f1.return_type.substitute_type_vars(&bindings);
      return self.fn_is_subtype(&inst, f2, current_ns, assumed_unions);
    }

    if f1.generics.is_empty() && !f2.generics.is_empty() {
      // `A <: ∀T. B` iff `A <: B[T := #skolem]` for fresh skolem variables not free in `A`.
      // Allocate globally unique skolem IDs so nested higher-rank comparisons never collide.
      static NEXT_SKOLEM_ID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
      let mut sub2 = HashMap::new();
      for g2 in f2.generics.iter() {
        let skolem_id = NEXT_SKOLEM_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let skolem = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from(format!("#skolem_{skolem_id}"))));
        let b2 = canonical_type_var_name(g2);
        sub2.insert(g2.clone(), skolem.clone());
        sub2.insert(Arc::from(b2), skolem.clone());
        sub2.insert(Arc::from(format!("'{b2}")), skolem);
      }
      let mut r2 = f2.clone();
      r2.generics = Arc::new(vec![]);
      r2.where_bounds = Arc::new(vec![]);
      r2.arg_types = f2.arg_types.iter().map(|a| a.substitute_type_vars(&sub2)).collect();
      r2.rest_type = f2.rest_type.as_ref().map(|r| r.substitute_type_vars(&sub2));
      r2.return_type = f2.return_type.substitute_type_vars(&sub2);
      return self.fn_is_subtype(f1, &r2, current_ns, assumed_unions);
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
  ///
  /// Allows a closed `defunion` expected type (at the top level or covariantly nested
  /// inside `Option`, `Result`, `List`, `Set`, `Map`, `Tuple`, `Nullable`, or any
  /// generic nominal `Enum`/`Struct`) to witness the upper bound of heterogeneous
  /// union-member branches, without widening open family headers like `AnyStruct`.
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

    if let (Some((e_exp, a_exp)), Some((e1, a1)), Some((e2, a2))) = (
      self.resolve_enum(&u_exp, current_ns),
      self.resolve_enum(&u_left, current_ns),
      self.resolve_enum(&u_right, current_ns),
    ) && same_enum_identity(&e_exp, &e1)
      && same_enum_identity(&e1, &e2)
      && a_exp.len() == a1.len()
      && a1.len() == a2.len()
    {
      let mut joined_args = Vec::with_capacity(a1.len());
      for ((exp_arg, x), y) in a_exp.iter().zip(a1.iter()).zip(a2.iter()) {
        joined_args.push(self.join_types_with_expected(exp_arg, x, y, current_ns)?);
      }
      return Some(Arc::new(CalcitTypeAnnotation::Enum(e_exp, Arc::new(joined_args))));
    }

    if let (Some((s_exp, a_exp)), Some((s1, a1)), Some((s2, a2))) = (
      self.resolve_struct(&u_exp, current_ns),
      self.resolve_struct(&u_left, current_ns),
      self.resolve_struct(&u_right, current_ns),
    ) && same_struct_identity(&s_exp, &s1)
      && same_struct_identity(&s1, &s2)
      && a_exp.len() == a1.len()
      && a1.len() == a2.len()
    {
      let mut joined_args = Vec::with_capacity(a1.len());
      for ((exp_arg, x), y) in a_exp.iter().zip(a1.iter()).zip(a2.iter()) {
        joined_args.push(self.join_types_with_expected(exp_arg, x, y, current_ns)?);
      }
      return Some(Arc::new(CalcitTypeAnnotation::Struct(s_exp, Arc::new(joined_args))));
    }

    match (u_exp.as_ref(), u_left.as_ref(), u_right.as_ref()) {
      (CalcitTypeAnnotation::List(e_exp), CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b)) => Some(Arc::new(
        CalcitTypeAnnotation::List(self.join_types_with_expected(e_exp, a, b, current_ns)?),
      )),
      (CalcitTypeAnnotation::Set(e_exp), CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b)) => Some(Arc::new(
        CalcitTypeAnnotation::Set(self.join_types_with_expected(e_exp, a, b, current_ns)?),
      )),
      (CalcitTypeAnnotation::Map(k_exp, v_exp), CalcitTypeAnnotation::Map(k1, v1), CalcitTypeAnnotation::Map(k2, v2)) => {
        Some(Arc::new(CalcitTypeAnnotation::Map(
          self.join_types_with_expected(k_exp, k1, k2, current_ns)?,
          self.join_types_with_expected(v_exp, v1, v2, current_ns)?,
        )))
      }
      (CalcitTypeAnnotation::Tuple(t_exp), CalcitTypeAnnotation::Tuple(t1), CalcitTypeAnnotation::Tuple(t2))
        if t_exp.len() == t1.len() && t1.len() == t2.len() =>
      {
        let mut items = Vec::with_capacity(t1.len());
        for ((exp_slot, x), y) in t_exp.iter().zip(t1.iter()).zip(t2.iter()) {
          items.push(self.join_types_with_expected(exp_slot, x, y, current_ns)?);
        }
        Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(items))))
      }
      (CalcitTypeAnnotation::Nullable(e_exp, o_exp), CalcitTypeAnnotation::Nullable(a, _), CalcitTypeAnnotation::Nullable(b, _)) => {
        Some(Arc::new(CalcitTypeAnnotation::Nullable(
          self.join_types_with_expected(e_exp, a, b, current_ns)?,
          *o_exp,
        )))
      }
      (CalcitTypeAnnotation::Nullable(e_exp, o_exp), CalcitTypeAnnotation::Nullable(a, _), other)
      | (CalcitTypeAnnotation::Nullable(e_exp, o_exp), other, CalcitTypeAnnotation::Nullable(a, _))
        if !matches!(other, CalcitTypeAnnotation::Nil) =>
      {
        Some(Arc::new(CalcitTypeAnnotation::Nullable(
          self.join_types_with_expected(e_exp, a, &Arc::new(other.clone()), current_ns)?,
          *o_exp,
        )))
      }
      _ => None,
    }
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

    if let (Some((s1, a1)), Some((s2, a2))) = (self.resolve_struct(&u_left, current_ns), self.resolve_struct(&u_right, current_ns))
      && same_struct_identity(&s1, &s2)
      && a1.len() == a2.len()
    {
      let mut joined_args = Vec::with_capacity(a1.len());
      for (x, y) in a1.iter().zip(a2.iter()) {
        joined_args.push(self.join_types(x, y, current_ns)?);
      }
      return Some(Arc::new(CalcitTypeAnnotation::Struct(s1, Arc::new(joined_args))));
    }

    if let (Some((e1, a1)), Some((e2, a2))) = (self.resolve_enum(&u_left, current_ns), self.resolve_enum(&u_right, current_ns))
      && same_enum_identity(&e1, &e2)
      && a1.len() == a2.len()
    {
      let mut joined_args = Vec::with_capacity(a1.len());
      for (x, y) in a1.iter().zip(a2.iter()) {
        joined_args.push(self.join_types(x, y, current_ns)?);
      }
      return Some(Arc::new(CalcitTypeAnnotation::Enum(e1, Arc::new(joined_args))));
    }

    if (is_any_struct_type(&u_left) && (is_any_struct_type(&u_right) || self.resolve_struct(&u_right, current_ns).is_some()))
      || (is_any_struct_type(&u_right) && self.resolve_struct(&u_left, current_ns).is_some())
    {
      return Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(Calcit::Tag(EdnTag::new("struct"))))));
    }

    let left_is_adhoc_enum = self
      .resolve_enum(&u_left, current_ns)
      .is_some_and(|(e, _)| is_anonymous_enum_def(&e));
    let right_is_adhoc_enum = self
      .resolve_enum(&u_right, current_ns)
      .is_some_and(|(e, _)| is_anonymous_enum_def(&e));
    if left_is_adhoc_enum && right_is_adhoc_enum {
      return Some(Arc::new(CalcitTypeAnnotation::enum_type(
        crate::calcit::internal_anonymous_enum_def(),
      )));
    }

    if (is_any_fn_type(&u_left) && (is_any_fn_type(&u_right) || self.resolve_to_fn(&u_right, current_ns).is_some()))
      || (is_any_fn_type(&u_right) && self.resolve_to_fn(&u_left, current_ns).is_some())
    {
      return Some(Arc::new(CalcitTypeAnnotation::DynFn));
    }

    match (u_left.as_ref(), u_right.as_ref()) {
      (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b)) => {
        Some(Arc::new(CalcitTypeAnnotation::List(self.join_types(a, b, current_ns)?)))
      }
      (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b)) => {
        Some(Arc::new(CalcitTypeAnnotation::Set(self.join_types(a, b, current_ns)?)))
      }
      (CalcitTypeAnnotation::Map(k1, v1), CalcitTypeAnnotation::Map(k2, v2)) => Some(Arc::new(CalcitTypeAnnotation::Map(
        self.join_types(k1, k2, current_ns)?,
        self.join_types(v1, v2, current_ns)?,
      ))),
      (CalcitTypeAnnotation::Tuple(t1), CalcitTypeAnnotation::Tuple(t2)) if t1.len() == t2.len() => {
        let mut items = Vec::with_capacity(t1.len());
        for (x, y) in t1.iter().zip(t2.iter()) {
          items.push(self.join_types(x, y, current_ns)?);
        }
        Some(Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(items))))
      }
      (CalcitTypeAnnotation::Nullable(a, o1), CalcitTypeAnnotation::Nullable(b, o2)) if o1 == o2 => {
        Some(Arc::new(CalcitTypeAnnotation::Nullable(self.join_types(a, b, current_ns)?, *o1)))
      }
      (CalcitTypeAnnotation::EnumDef(_), CalcitTypeAnnotation::EnumDef(_)) => Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new(
        Calcit::Tag(EdnTag::new("enum-def")),
      )))),
      (CalcitTypeAnnotation::StructDef(_), CalcitTypeAnnotation::StructDef(_)) => Some(Arc::new(CalcitTypeAnnotation::Custom(
        Arc::new(Calcit::Tag(EdnTag::new("struct-def"))),
      ))),
      (CalcitTypeAnnotation::Nil, other) | (other, CalcitTypeAnnotation::Nil) => Some(CalcitTypeAnnotation::lift_with_nil(
        &Arc::new(other.clone()),
        crate::calcit::NullableOrigin::Inferred,
      )),
      (CalcitTypeAnnotation::Nullable(inner, origin), other) | (other, CalcitTypeAnnotation::Nullable(inner, origin)) => {
        let joined = self.join_types(inner, &Arc::new(other.clone()), current_ns)?;
        Some(Arc::new(CalcitTypeAnnotation::Nullable(joined, *origin)))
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
        && !(matches!(expected_trait.name.ref_str(), "Debug" | "Eq" | "Hash") && is_core_trait_ref(expected_trait))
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
    if is_any_struct_type(ty) {
      return builtin_trait_names_for_struct().contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait);
    }
    if is_any_enum_type(ty) {
      return builtin_trait_names_for_enum().contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait);
    }
    if is_any_fn_type(ty) {
      return builtin_primitive_traits(ty).contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait);
    }
    if let Some(t) = self.resolve_trait(ty, current_ns) {
      return trait_proves_trait(&t, expected_trait)
        || (!matches!(ty, CalcitTypeAnnotation::DynTrait(_))
          && builtin_primitive_traits(&CalcitTypeAnnotation::Trait(t)).contains(&expected_trait.name.ref_str())
          && is_core_trait_ref(expected_trait));
    }
    if let CalcitTypeAnnotation::TraitSet(ts) = ty {
      return ts.iter().any(|t| trait_proves_trait(t, expected_trait));
    }

    if let Some((struct_def, _)) = self.resolve_struct(ty, current_ns) {
      if struct_def
        .impls
        .iter()
        .any(|imp| imp.origin().is_some_and(|origin| trait_proves_trait(origin, expected_trait)))
      {
        return true;
      }
      if self.program_has_impl_for_nominal(expected_trait, Some(&struct_def), None, current_ns) {
        return true;
      }
      return builtin_trait_names_for_struct().contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait);
    }

    if let Some((enum_def, _)) = self.resolve_enum(ty, current_ns) {
      if enum_def
        .impls()
        .iter()
        .any(|imp| imp.origin().is_some_and(|origin| trait_proves_trait(origin, expected_trait)))
      {
        return true;
      }
      if self.program_has_impl_for_nominal(expected_trait, None, Some(&enum_def), current_ns) {
        return true;
      }
      return builtin_trait_names_for_enum().contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait);
    }

    builtin_primitive_traits(ty).contains(&expected_trait.name.ref_str()) && is_core_trait_ref(expected_trait)
  }

  /// Resolve a (possibly name-only) trait reference to its full registered definition.
  pub(super) fn hydrate_trait(&self, t: &Arc<CalcitTrait>, current_ns: &str) -> Arc<CalcitTrait> {
    if !t.requires.is_empty() {
      return t.clone();
    }
    let by_ref = t
      .definition_ref
      .as_deref()
      .and_then(|def_ref| self.traits.get(def_ref).or_else(|| CORE_STDLIB_INDEX.traits.get(def_ref)));
    let by_local_name = || {
      let local_key = format!("{current_ns}/{}", t.name);
      self.traits.get(&local_key).or_else(|| CORE_STDLIB_INDEX.traits.get(&local_key))
    };
    by_ref
      .or_else(|| if t.definition_ref.is_none() { by_local_name() } else { None })
      .cloned()
      .unwrap_or_else(|| t.clone())
  }

  pub(super) fn program_has_impl_for_nominal(
    &self,
    expected_trait: &CalcitTrait,
    target_struct: Option<&Arc<CalcitStructDef>>,
    target_enum: Option<&Arc<CalcitEnumDef>>,
    _current_ns: &str,
  ) -> bool {
    for (imp_ns, imp) in &self.impls {
      let Some(origin) = &imp.origin else {
        continue;
      };
      if !trait_proves_trait(origin, expected_trait) {
        continue;
      }
      for (_, method_expr) in &imp.methods {
        if let Some(fn_sig) = method_expr.ty.resolve_to_fn()
          && let Some(recv_ty) = fn_sig.arg_types.first()
        {
          if let Some(expected_s) = target_struct
            && let Some((recv_s, _)) = self.resolve_struct(recv_ty, imp_ns)
            && same_struct_identity(&recv_s, expected_s)
          {
            return true;
          }
          if let Some(expected_e) = target_enum
            && let Some((recv_e, _)) = self.resolve_enum(recv_ty, imp_ns)
            && same_enum_identity(&recv_e, expected_e)
          {
            return true;
          }
        }
      }
    }
    false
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

pub(super) fn is_core_trait_ref(trait_def: &CalcitTrait) -> bool {
  CalcitTypeAnnotation::trait_is_core_ref(trait_def)
}

pub(super) fn type_ref_names_match(a: &str, b: &str) -> bool {
  CalcitTypeAnnotation::type_ref_names_match_symmetric(a, b)
}

pub(super) fn builtin_trait_names_for_struct() -> &'static [&'static str] {
  CalcitTypeAnnotation::BUILTIN_STRUCT_TRAIT_NAMES
}

pub(super) fn builtin_trait_names_for_enum() -> &'static [&'static str] {
  CalcitTypeAnnotation::BUILTIN_ENUM_TRAIT_NAMES
}

pub(super) fn builtin_primitive_traits(ty: &CalcitTypeAnnotation) -> &'static [&'static str] {
  match ty {
    CalcitTypeAnnotation::List(_) => CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-list-impls"),
    CalcitTypeAnnotation::Tuple(slots) => CalcitTypeAnnotation::builtin_tuple_trait_names(slots),
    CalcitTypeAnnotation::Map(_, _) => CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-map-impls"),
    CalcitTypeAnnotation::Set(_) => CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-set-impls"),
    CalcitTypeAnnotation::String => CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-string-impls"),
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => {
      CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-number-impls")
    }
    CalcitTypeAnnotation::Bool | CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Symbol => {
      CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-text-scalar-impls")
    }
    CalcitTypeAnnotation::Unit | CalcitTypeAnnotation::Nil => {
      CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-scalar-impls")
    }
    CalcitTypeAnnotation::Buffer => CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-buffer-impls"),
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => &["Debug", "Eq", "Hash"],
    CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Ref(_, _) | CalcitTypeAnnotation::BufList => {
      CalcitTypeAnnotation::builtin_core_trait_names_for_impl_list("&core-ref-impls")
    }
    CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::EnumDef(_) | CalcitTypeAnnotation::Trait(_) => {
      &["Debug", "Eq", "Hash", "Compare"]
    }
    CalcitTypeAnnotation::Custom(c)
      if matches!(
        c.as_ref(),
        Calcit::Tag(t) if matches!(t.ref_str(), "struct-def" | "enum-def" | "trait" | "impl" | "union-def")
      ) || matches!(c.as_ref(), Calcit::Impl(_))
        || matches!(c.as_ref(), Calcit::UnionDef(u) if u.name.ref_str() != "BranchJoin") =>
    {
      &["Debug", "Eq", "Hash", "Compare"]
    }
    _ => &[],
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

pub(super) fn is_any_struct_type(ty: &CalcitTypeAnnotation) -> bool {
  ty.is_any_struct_family()
}

pub(super) fn is_any_enum_type(ty: &CalcitTypeAnnotation) -> bool {
  ty.is_any_enum_family()
}

/// `::` tuples are typed as `calcit.core/AnonymousEnum`, whose variants and payloads are open.
pub(super) fn is_anonymous_enum_def(def: &CalcitEnumDef) -> bool {
  CalcitTypeAnnotation::is_anonymous_enum_def(def)
}

pub(super) fn is_any_fn_type(ty: &CalcitTypeAnnotation) -> bool {
  ty.is_any_fn_family()
}

pub(super) fn contains_dynamic_shallow(ty: &CalcitTypeAnnotation) -> bool {
  matches!(ty, CalcitTypeAnnotation::Dynamic)
}

/// Recursively check whether a type annotation contains `Dynamic`.
pub fn contains_dynamic_type(ty: &CalcitTypeAnnotation) -> bool {
  ty.contains_dynamic()
}

pub(super) fn has_never_type_arg(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::Never => true,
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner, _) => has_never_type_arg(inner),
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
  for method_ty in trait_def.method_types.iter() {
    let Some(sig) = method_ty.resolve_to_fn() else {
      return false;
    };
    if sig.arg_types.is_empty() {
      return false;
    }
    if sig.arg_types.iter().skip(1).any(|p| mentions_self_type_var(p)) || sig.rest_type.as_deref().is_some_and(mentions_self_type_var) {
      return false;
    }
  }
  trait_def.requires.iter().all(|req| is_trait_object_safe(req))
}

pub(super) fn mentions_self_type_var(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::TypeVar(name) => name.trim_start_matches('\'') == "Self",
    CalcitTypeAnnotation::List(i)
    | CalcitTypeAnnotation::Set(i)
    | CalcitTypeAnnotation::Ref(i, _)
    | CalcitTypeAnnotation::Variadic(i)
    | CalcitTypeAnnotation::Nullable(i, _) => mentions_self_type_var(i),
    CalcitTypeAnnotation::Map(k, v) => mentions_self_type_var(k) || mentions_self_type_var(v),
    CalcitTypeAnnotation::Tuple(items)
    | CalcitTypeAnnotation::Struct(_, items)
    | CalcitTypeAnnotation::Enum(_, items)
    | CalcitTypeAnnotation::TypeRef(_, items) => items.iter().any(|i| mentions_self_type_var(i)),
    CalcitTypeAnnotation::Fn(sig) => {
      sig.arg_types.iter().any(|a| mentions_self_type_var(a))
        || sig.rest_type.as_deref().is_some_and(mentions_self_type_var)
        || mentions_self_type_var(&sig.return_type)
    }
    _ => false,
  }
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
  Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    runtime_arity: None,
    generics: Arc::new(id_generics),
    where_bounds: Arc::new(vec![]),
    arg_types: func.params.iter().map(|p| p.ty.clone()).collect(),
    return_type: func.return_ty.clone(),
    fn_kind: SchemaKind::Fn,
    rest_type: rest_elem,
    features: Arc::new(HashSet::new()),
  })))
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
  match ty {
    CalcitTypeAnnotation::TypeVar(v) => {
      out.insert(canonical_type_var_name(v).to_owned());
    }
    CalcitTypeAnnotation::List(i)
    | CalcitTypeAnnotation::Set(i)
    | CalcitTypeAnnotation::Ref(i, _)
    | CalcitTypeAnnotation::Variadic(i)
    | CalcitTypeAnnotation::Nullable(i, _) => collect_free_type_var_names(i, out),
    CalcitTypeAnnotation::Map(k, v) => {
      collect_free_type_var_names(k, out);
      collect_free_type_var_names(v, out);
    }
    CalcitTypeAnnotation::Tuple(items)
    | CalcitTypeAnnotation::Struct(_, items)
    | CalcitTypeAnnotation::Enum(_, items)
    | CalcitTypeAnnotation::TypeRef(_, items) => {
      for item in items.iter() {
        collect_free_type_var_names(item, out);
      }
    }
    CalcitTypeAnnotation::Fn(sig) => {
      for a in &sig.arg_types {
        collect_free_type_var_names(a, out);
      }
      if let Some(r) = &sig.rest_type {
        collect_free_type_var_names(r, out);
      }
      collect_free_type_var_names(&sig.return_type, out);
    }
    _ => {}
  }
}

pub(super) fn specialize_trait_method_sig(
  method_sig: &CalcitFnTypeAnnotation,
  recv_ty: &Arc<CalcitTypeAnnotation>,
) -> CalcitFnTypeAnnotation {
  let mut self_sub: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  self_sub.insert(Arc::from("Self"), recv_ty.clone());
  self_sub.insert(Arc::from("'Self"), recv_ty.clone());

  let mut bound_recv_canon: Option<String> = None;
  if let Some(CalcitTypeAnnotation::TypeVar(recv_tv)) = method_sig.arg_types.first().map(AsRef::as_ref) {
    let canon = canonical_type_var_name(recv_tv).to_owned();
    self_sub.insert(recv_tv.clone(), recv_ty.clone());
    self_sub.insert(Arc::from(canon.as_str()), recv_ty.clone());
    self_sub.insert(Arc::from(format!("'{canon}")), recv_ty.clone());
    bound_recv_canon = Some(canon);
  }

  let mut out = method_sig.clone();
  if let Some(canon) = &bound_recv_canon {
    out.generics = Arc::new(
      method_sig
        .generics
        .iter()
        .filter(|g| canonical_type_var_name(g) != canon.as_str())
        .cloned()
        .collect(),
    );
    out.where_bounds = Arc::new(
      method_sig
        .where_bounds
        .iter()
        .filter(|wb| canonical_type_var_name(&wb.name) != canon.as_str())
        .cloned()
        .collect(),
    );
  }
  out.arg_types = method_sig.arg_types.iter().map(|a| a.substitute_type_vars(&self_sub)).collect();
  out.rest_type = method_sig.rest_type.as_ref().map(|r| r.substitute_type_vars(&self_sub));
  out.return_type = method_sig.return_type.substitute_type_vars(&self_sub);
  out
}
