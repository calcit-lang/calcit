use super::super::*;

/// #2611: `:where (T AnyStruct)` is a family bound.
/// It parses as a bare trait reference named after the family; this names the
/// family such a reference stands for.
pub(crate) fn family_of_bound_trait(trait_def: &CalcitTrait) -> Option<&'static str> {
  if trait_def.runtime_id.is_some() || trait_def.definition_ref.is_some() || !trait_def.methods.is_empty() {
    return None;
  }
  match trait_def.name.ref_str() {
    "AnyStruct" => Some("AnyStruct"),
    _ => None,
  }
}

pub(in super::super) fn capability_has_family(capability: &CalcitTypeAnnotation, family: &str) -> bool {
  match capability {
    CalcitTypeAnnotation::TraitSet(traits) => traits.iter().any(|trait_def| family_of_bound_trait(trait_def) == Some(family)),
    _ => false,
  }
}

/// A family bound admits only a named member: a concrete enum (or struct), or
/// a type variable carrying the same bound. The family itself and `Dynamic`
/// are not members, so the caller's concrete type is never lost.
pub(in super::super) fn is_family_member(actual: &CalcitTypeAnnotation, family: &str, capabilities: Option<&TypeBindings>) -> bool {
  if let CalcitTypeAnnotation::TypeVar(name) = actual {
    return capabilities
      .and_then(|items| items.get(name))
      .is_some_and(|capability| capability_has_family(capability, family));
  }
  if actual.open_family_name().is_some()
    || matches!(
      actual,
      CalcitTypeAnnotation::Dynamic
        | CalcitTypeAnnotation::Union(_)
        | CalcitTypeAnnotation::TraitDef(_)
        | CalcitTypeAnnotation::ImplDef(_)
        | CalcitTypeAnnotation::OpenFamily(_)
    )
  {
    return false;
  }
  CalcitTypeAnnotation::open_family_type(family).is_some_and(|node| actual.is_proven_for(&node))
}

/// `Some` when `required` involves a family bound: at a call site the bound
/// itself (possibly beside traits), or inside the function body the family
/// type that a bounded type variable is passed to.
pub(in super::super) fn family_bound_proof(
  actual: &CalcitTypeAnnotation,
  required: &CalcitTypeAnnotation,
  capabilities: Option<&TypeBindings>,
) -> Option<bool> {
  let required_traits: &[Arc<CalcitTrait>] = match required {
    CalcitTypeAnnotation::TraitSet(traits) => traits.as_slice(),
    _ => {
      // Substitution rebuilds nodes, so match the family by shape, not identity.
      let family = match required {
        _ if required == ANY_STRUCT_TYPE.as_ref() => "AnyStruct",
        _ => return None,
      };
      let CalcitTypeAnnotation::TypeVar(name) = actual else {
        return None;
      };
      let capability = capabilities?.get(name)?;
      return capability_has_family(capability, family).then_some(true);
    }
  };
  if !required_traits.iter().any(|trait_def| family_of_bound_trait(trait_def).is_some()) {
    return None;
  }
  Some(required_traits.iter().all(|trait_def| match family_of_bound_trait(trait_def) {
    Some(family) => is_family_member(actual, family, capabilities),
    None => proves_trait_bound(actual, &CalcitTypeAnnotation::trait_bound(trait_def.clone()), capabilities),
  }))
}

/// Capability evidence proves only a trait obligation, never value identity.
pub(crate) fn proves_trait_bound(
  actual: &CalcitTypeAnnotation,
  required: &CalcitTypeAnnotation,
  capabilities: Option<&TypeBindings>,
) -> bool {
  if let Some(proven) = family_bound_proof(actual, required, capabilities) {
    return proven;
  }
  let capability = match actual {
    CalcitTypeAnnotation::TypeVar(name) => capabilities.and_then(|items| items.get(name)).map(AsRef::as_ref),
    _ => None,
  };
  let Some(capability) = capability else {
    return actual.is_proven_for(required);
  };
  let provided = match capability {
    CalcitTypeAnnotation::TraitSet(traits) => traits.as_slice(),
    _ => return false,
  };
  match required {
    CalcitTypeAnnotation::TraitSet(required) => required.iter().all(|required| {
      provided
        .iter()
        .any(|actual| CalcitTypeAnnotation::trait_annotation_proves(actual, required))
    }),
    CalcitTypeAnnotation::TypeRef(reference, args) if args.is_empty() => provided.iter().any(|actual| {
      actual.validate_reachable_method_schemas().is_ok() && CalcitTypeAnnotation::trait_upcasts_to_type_ref(actual, reference)
    }),
    _ => false,
  }
}

/// Environment lookup callbacks for checking whether a type satisfies a trait
/// obligation without consulting mutable global program caches.
pub(crate) trait TraitImplContext {
  fn unfold(&self, ty: &CalcitTypeAnnotation) -> Arc<CalcitTypeAnnotation>;
  fn hydrate_trait(&self, t: &Arc<CalcitTrait>) -> Arc<CalcitTrait>;
  fn resolve_closed_union_members(&self, ty: &CalcitTypeAnnotation) -> Option<(String, Vec<Arc<CalcitTypeAnnotation>>)>;
  fn resolve_trait(&self, ty: &CalcitTypeAnnotation) -> Option<Arc<CalcitTrait>>;
  fn resolve_struct(&self, ty: &CalcitTypeAnnotation) -> Option<(Arc<CalcitStructDef>, Vec<Arc<CalcitTypeAnnotation>>)>;
  fn resolve_enum(&self, ty: &CalcitTypeAnnotation) -> Option<(Arc<CalcitEnumDef>, Vec<Arc<CalcitTypeAnnotation>>)>;
  fn program_has_impl_for_nominal(
    &self,
    expected_trait: &CalcitTrait,
    target_struct: Option<&Arc<CalcitStructDef>>,
    target_enum: Option<&Arc<CalcitEnumDef>>,
  ) -> bool;
}

/// Check whether `raw_ty` satisfies `expected_trait` under `ctx` and active
/// `tv_bounds`, using coinductive cycle tracking for closed unions.
pub(crate) fn type_implements_trait_with<C: TraitImplContext>(
  ctx: &C,
  raw_ty: &CalcitTypeAnnotation,
  expected_trait: &CalcitTrait,
  tv_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
) -> bool {
  fn inner<C: TraitImplContext>(
    ctx: &C,
    raw_ty: &CalcitTypeAnnotation,
    expected_trait: &CalcitTrait,
    tv_bounds: &HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
    visited: &mut HashSet<String>,
  ) -> bool {
    use CalcitTypeAnnotation as Ty;

    let unfolded = ctx.unfold(raw_ty);
    let ty = unfolded.as_ref();
    if matches!(ty, Ty::Never) {
      return true;
    }
    if let Ty::TypeVar(v) = ty {
      return lookup_type_var_bounds(tv_bounds, v)
        .is_some_and(|bs| bs.iter().any(|b| ctx.hydrate_trait(b).proves_trait(expected_trait)));
    }
    if let Some((uk, members)) = ctx.resolve_closed_union_members(ty) {
      if uk.starts_with("BranchJoin:") && !Ty::has_core_trait_name(&["Debug", "Eq", "Hash"], expected_trait) {
        return false;
      }
      return !visited.insert(uk) || (!members.is_empty() && members.iter().all(|m| inner(ctx, m, expected_trait, tv_bounds, visited)));
    }
    let has_core = |names: &[&str]| Ty::has_core_trait_name(names, expected_trait);
    if let Some(t) = ctx.resolve_trait(ty) {
      return t.proves_trait(expected_trait)
        || (!matches!(ty, Ty::DynTrait(_)) && has_core(Ty::trait_bound(t).builtin_primitive_traits()));
    }
    if let Ty::TraitSet(ts) = ty {
      return ts.iter().any(|t| t.proves_trait(expected_trait));
    }
    let has_attached = |impls: &[Arc<CalcitImpl>]| impls.iter().any(|i| i.origin().is_some_and(|o| o.proves_trait(expected_trait)));
    if let Some((sd, _)) = ctx.resolve_struct(ty) {
      return has_attached(&sd.impls)
        || ctx.program_has_impl_for_nominal(expected_trait, Some(&sd), None)
        || has_core(Ty::BUILTIN_STRUCT_TRAIT_NAMES);
    }
    if let Some((ed, _)) = ctx.resolve_enum(ty) {
      return has_attached(ed.impls())
        || ctx.program_has_impl_for_nominal(expected_trait, None, Some(&ed))
        || (ed.core_helper_prefix().is_some() && has_core(&["Mappable"]))
        || (ed.core_helper_prefix() == Some("option") && has_core(&["Foldable"]))
        || has_core(Ty::BUILTIN_ENUM_TRAIT_NAMES);
    }
    has_core(ty.builtin_primitive_traits())
  }

  inner(ctx, raw_ty, expected_trait, tv_bounds, &mut HashSet::new())
}
