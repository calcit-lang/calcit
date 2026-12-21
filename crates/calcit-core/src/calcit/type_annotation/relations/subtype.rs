use std::sync::atomic::{AtomicUsize, Ordering};

use super::super::*;

/// Resolver and policy callbacks for the authoritative static subtype kernel
/// ([`is_subtype_with`] and [`fn_is_subtype_with`]).
///
/// Keeping environment lookups behind a trait lets both self-contained
/// program-scoped checkers (such as `CoreLintEnv`, which avoids global
/// thread-local caches) and any future static-core verifiers share one
/// subtyping, variance, union, nominal, and System-F function engine.
pub(crate) trait SubtypeContext {
  /// Unfold type aliases (and any checker-specific wrapper normalization).
  fn unfold(&self, ty: &CalcitTypeAnnotation) -> Arc<CalcitTypeAnnotation>;

  /// Resolve a closed union (`defunion` or `try` `BranchJoin`) to its stable
  /// cycle-tracking key and member list.
  fn resolve_closed_union_members(&self, ty: &CalcitTypeAnnotation) -> Option<(String, Vec<Arc<CalcitTypeAnnotation>>)>;

  /// Compute a structural identity key for coinductive cycle detection when
  /// comparing a closed union against a non-union expected type.
  fn structural_type_identity_key(&self, ty: &Arc<CalcitTypeAnnotation>) -> String;

  /// Resolve a nominal struct type (including `TypeRef`) to its definition and applied type arguments.
  fn resolve_struct(&self, ty: &CalcitTypeAnnotation) -> Option<(Arc<CalcitStructDef>, Vec<Arc<CalcitTypeAnnotation>>)>;

  /// Resolve a nominal enum type (including `TypeRef`) to its definition and applied type arguments.
  fn resolve_enum(&self, ty: &CalcitTypeAnnotation) -> Option<(Arc<CalcitEnumDef>, Vec<Arc<CalcitTypeAnnotation>>)>;

  /// Resolve a trait / `DynTrait` / single-element `TraitSet` to its hydrated [`CalcitTrait`].
  fn resolve_trait(&self, ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTrait>>;

  /// Resolve a callable annotation (including aliased `TypeRef`s) to its [`CalcitFnTypeAnnotation`].
  fn resolve_to_fn(&self, ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitFnTypeAnnotation>>;

  /// Match `template` against `actual` to bind declared generic parameters in `generics`.
  fn bind_generic_vars(
    &self,
    template: &CalcitTypeAnnotation,
    actual: &Arc<CalcitTypeAnnotation>,
    generics: &[Arc<str>],
    bindings: &mut TypeBindings,
  ) -> bool;

  /// Verify that all `:where` bounds are satisfied under `bindings` and `skolem_bounds`.
  fn where_bounds_satisfied(
    &self,
    where_bounds: &[CalcitGenericBound],
    bindings: &TypeBindings,
    skolem_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  ) -> bool;

  /// Policy: reject `Dynamic` on either side of the subtype relation.
  ///
  /// Static core (`typed_ir_lint`) sets this to `true` because open boundaries
  /// (`allow_decode_dyn`, JS FFI decode) are checked explicitly by callers
  /// before invoking subtyping. When `false`, `T <: Dynamic` holds while
  /// `Dynamic <: T` (for non-`Dynamic` `T`) still fails static proof.
  fn reject_dynamic(&self) -> bool {
    true
  }

  /// Policy: normalize `TraitDef(t)` to a single-element `TraitSet` (`trait_bound`)
  /// before running subtyping so trait descriptors and trait bounds unify cleanly.
  fn normalize_trait_def_to_bound(&self) -> bool {
    true
  }
}

/// Check whether `raw_actual` is a subtype of `raw_expected` under `ctx` with
/// coinductive cycle assumptions in `assumed`.
pub(crate) fn is_subtype_with<C: SubtypeContext>(
  ctx: &C,
  raw_actual: &CalcitTypeAnnotation,
  raw_expected: &CalcitTypeAnnotation,
  assumed: &mut HashSet<(String, String)>,
) -> bool {
  use CalcitTypeAnnotation as Ty;

  let norm = |ty: &Ty| {
    let u = ctx.unfold(ty);
    if ctx.normalize_trait_def_to_bound()
      && let Ty::TraitDef(t) = u.as_ref()
    {
      return Arc::new(Ty::trait_bound(t.clone()));
    }
    u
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
    return is_subtype_with(ctx, pa.as_deref().unwrap_or(actual), pe.as_deref().unwrap_or(expected), assumed);
  }

  if matches!(actual, Ty::Dynamic) || matches!(expected, Ty::Dynamic) {
    return !ctx.reject_dynamic() && matches!(expected, Ty::Dynamic);
  }

  if matches!((actual, expected), (Ty::Union(u), Ty::OpenFamily(OpenTypeFamily::UnionDef)) if u.name.ref_str() != "BranchJoin") {
    return true;
  }

  // Closed union subtyping (`defunion` and `try` `BranchJoin`) with coinductive cycle assumptions.
  match (ctx.resolve_closed_union_members(actual), ctx.resolve_closed_union_members(expected)) {
    (Some((u1_key, u1_members)), maybe_u2) => {
      let rhs_key = match maybe_u2 {
        Some((u2_key, _)) if u1_key == u2_key && !u1_key.starts_with("BranchJoin:") => return true,
        Some((u2_key, _)) => u2_key,
        None => format!("ty:{}", ctx.structural_type_identity_key(&u_expected)),
      };
      let pair = (u1_key, rhs_key);
      if !assumed.insert(pair.clone()) {
        return true;
      }
      let ok = !u1_members.is_empty() && u1_members.iter().all(|m| is_subtype_with(ctx, m, expected, assumed));
      assumed.remove(&pair);
      return ok;
    }
    (None, Some((_, u2_members))) => return u2_members.iter().any(|m| is_subtype_with(ctx, actual, m, assumed)),
    (None, None) => {}
  }

  // Closed family headers (`AnyStruct`, `AnyEnum`, `AnyFn`).
  if (expected.is_any_struct_family() && (actual.is_any_struct_family() || ctx.resolve_struct(actual).is_some()))
    || (expected.is_any_enum_family() && (actual.is_any_enum_family() || ctx.resolve_enum(actual).is_some()))
    || (expected.is_any_fn_family() && (actual.is_any_fn_family() || ctx.resolve_to_fn(actual).is_some()))
  {
    return true;
  }

  // Anonymous enum structural subtyping: a named enum satisfies an anonymous
  // enum target when every expected variant exists with matching arity and
  // covariant substituted payload types.
  if let Ty::Enum(exp_def, exp_args) = expected
    && exp_args.is_empty()
    && Ty::is_anonymous_enum_def(exp_def)
    && !exp_def.variants().is_empty()
    && let Some((act_def, act_args)) = ctx.resolve_enum(actual)
    && !Ty::is_anonymous_enum_def(&act_def)
  {
    let act_subst = build_type_var_subst(act_def.generics(), &act_args);
    let ok = exp_def.variants().iter().all(|ev| {
      act_def.find_variant_by_name(ev.tag.ref_str()).is_some_and(|av| {
        let (ep, ap) = (ev.payload_types(), av.payload_types());
        ep.len() == ap.len()
          && ep
            .iter()
            .zip(ap)
            .all(|(e, a)| is_subtype_with(ctx, &Ty::subst_type_vars_opt(a, &act_subst), e, assumed))
      })
    });
    if ok {
      return true;
    }
  }

  let sub = |a: &Ty, b: &Ty, ass: &mut HashSet<(String, String)>| is_subtype_with(ctx, a, b, ass);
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

  if let (Some((s1, a1)), Some((s2, a2))) = (ctx.resolve_struct(actual), ctx.resolve_struct(expected)) {
    return CalcitStructDef::same_identity(&s1, &s2) && nom_ok(s1.generics.is_empty() && s2.generics.is_empty(), &a1, &a2, assumed);
  }
  if let (Some((e1, a1)), Some((e2, a2))) = (ctx.resolve_enum(actual), ctx.resolve_enum(expected)) {
    return CalcitEnumDef::same_identity(&e1, &e2) && nom_ok(e1.generics().is_empty() && e2.generics().is_empty(), &a1, &a2, assumed);
  }
  if let (Some(t1), Some(t2)) = (ctx.resolve_trait(actual), ctx.resolve_trait(expected))
    && matches!(actual, Ty::DynTrait(_)) == matches!(expected, Ty::DynTrait(_))
  {
    return t1.proves_trait(&t2);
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
    | (Ty::Nullable(a), Ty::Nullable(b))
    | (Ty::JsPromise(a), Ty::JsPromise(b)) => sub(a, b, assumed),
    (Ty::Map(k1, v1), Ty::Map(k2, v2)) => sub(k1, k2, assumed) && sub(v1, v2, assumed),
    (Ty::Tuple(i1), Ty::Tuple(i2)) => sub_slice(i1, i2, assumed),
    (Ty::Tuple(items), Ty::List(elem)) => items.iter().all(|i| sub(i, elem, assumed)),
    // Mutable containers (`Ref<T>` and `BufList<T>`) are strictly invariant.
    (Ty::Ref(a, _), Ty::Ref(b, _)) | (Ty::BufList(a), Ty::BufList(b)) => sub(a, b, assumed) && sub(b, a, assumed),
    (Ty::StructDef(s1), Ty::StructDef(s2)) => CalcitStructDef::same_identity(s1, s2),
    (Ty::EnumDef(e1), Ty::EnumDef(e2)) => CalcitEnumDef::same_identity(e1, e2),
    (Ty::Tag, Ty::OpenFamily(OpenTypeFamily::UnionDef)) => true,
    (Ty::Tag, Ty::Union(u)) => u.name.ref_str() != "BranchJoin",
    (Ty::Fn(f1), Ty::Fn(f2)) => fn_is_subtype_with(ctx, f1, f2, assumed),
    (Ty::TypeVar(v1), Ty::TypeVar(v2)) => Ty::canonical_type_var_name(v1) == Ty::canonical_type_var_name(v2),
    (Ty::TypeRef(n1, a1), Ty::TypeRef(n2, a2)) => Ty::type_ref_names_match_symmetric(n1, n2) && sub_slice(a1, a2, assumed),
    (_, Ty::Nullable(b)) => sub(actual, b, assumed),
    _ => false,
  }
}

/// Check whether function signature `f1` is a subtype of `f2` under `ctx`,
/// handling overloaded `cases`, System-F polymorphic skolemization/instantiation,
/// arity subsumption, contravariant parameters, and covariant return types.
pub(crate) fn fn_is_subtype_with<C: SubtypeContext>(
  ctx: &C,
  f1: &CalcitFnTypeAnnotation,
  f2: &CalcitFnTypeAnnotation,
  assumed: &mut HashSet<(String, String)>,
) -> bool {
  use CalcitTypeAnnotation as Ty;

  if !f1.cases.is_empty() {
    return if !f2.cases.is_empty() {
      f2.cases
        .iter()
        .all(|c2| f1.cases.iter().any(|c1| fn_is_subtype_with(ctx, c1, c2, assumed)))
    } else {
      f1.cases.iter().any(|c1| fn_is_subtype_with(ctx, c1, f2, assumed))
    };
  }

  // Unified System-F subtyping: skolemize `f2`'s generics, instantiate `f1`'s generics, verify `where`-bounds.
  if !f1.generics.is_empty() || !f2.generics.is_empty() {
    static NEXT_SKOLEM_ID: AtomicUsize = AtomicUsize::new(0);
    let (f2_mono, skolem_bounds) = if !f2.generics.is_empty() {
      let id = NEXT_SKOLEM_ID.fetch_add(1, Ordering::Relaxed);
      let (fresh, bounds) = f2.skolemize_generics(&format!("#skolem_{id}_"), false);
      (Some(fresh), bounds)
    } else {
      (None, HashMap::new())
    };
    let f2_ref = f2_mono.as_ref().unwrap_or(f2);
    if f1.generics.is_empty() {
      return fn_is_subtype_with(ctx, f1, f2_ref, assumed);
    }
    let generics = f1.generics.as_slice();
    if f1.where_bounds.iter().any(|wb| {
      !generics
        .iter()
        .any(|g| Ty::canonical_type_var_name(g) == Ty::canonical_type_var_name(&wb.name))
    }) {
      return false;
    }
    let mut bindings = HashMap::new();
    for (idx, exp_p) in f2_ref.arg_types.iter().enumerate() {
      if let Some(t) = f1.expected_arg_type(idx)
        && !ctx.bind_generic_vars(t, exp_p, generics, &mut bindings)
      {
        return false;
      }
    }
    if let (Some(r1), Some(r2)) = (&f1.rest_type, &f2_ref.rest_type)
      && !ctx.bind_generic_vars(r1, r2, generics, &mut bindings)
    {
      return false;
    }
    let _ = ctx.bind_generic_vars(&f1.return_type, &f2_ref.return_type, generics, &mut bindings);
    for g in generics {
      if lookup_type_var_binding(&bindings, g).is_none() {
        insert_type_var_binding(&mut bindings, g, Arc::new(Ty::Never));
      }
    }
    if !ctx.where_bounds_satisfied(&f1.where_bounds, &bindings, &skolem_bounds) {
      return false;
    }
    let mut f1_inst = f1.substitute_types(&bindings, false);
    f1_inst.generics = Arc::new(vec![]);
    f1_inst.where_bounds = Arc::new(vec![]);
    return fn_is_subtype_with(ctx, &f1_inst, f2_ref, assumed);
  }

  if !f1.call_arity().subsumes(&f2.call_arity()) {
    return false;
  }
  f1.all_param_pairs(f2, |actual, expected| is_subtype_with(ctx, expected, actual, assumed))
    && is_subtype_with(ctx, &f1.return_type, &f2.return_type, assumed)
}

/// Mutual subtyping (`a <: b && b <: a`) under `ctx`.
pub(crate) fn types_equivalent_with<C: SubtypeContext>(ctx: &C, a: &CalcitTypeAnnotation, b: &CalcitTypeAnnotation) -> bool {
  is_subtype_with(ctx, a, b, &mut HashSet::new()) && is_subtype_with(ctx, b, a, &mut HashSet::new())
}
