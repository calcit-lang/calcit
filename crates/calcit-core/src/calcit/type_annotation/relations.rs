use super::*;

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

pub(super) fn capability_has_family(capability: &CalcitTypeAnnotation, family: &str) -> bool {
  match capability {
    CalcitTypeAnnotation::TraitSet(traits) => traits.iter().any(|trait_def| family_of_bound_trait(trait_def) == Some(family)),
    _ => false,
  }
}

/// A family bound admits only a named member: a concrete enum (or struct), or
/// a type variable carrying the same bound. The family itself and `Dynamic`
/// are not members, so the caller's concrete type is never lost.
pub(super) fn is_family_member(actual: &CalcitTypeAnnotation, family: &str, capabilities: Option<&TypeBindings>) -> bool {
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
pub(super) fn family_bound_proof(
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

/// One call's inference variables are distinct from the caller's rigid variables.
/// Source annotations and diagnostics keep their original names.
#[derive(Clone, Default)]
pub(crate) struct CallTypeProof {
  pub(super) renaming: TypeBindings,
  pub(super) bindings: TypeBindings,
  pub(super) fresh_names: HashSet<Arc<str>>,
  pub(super) prepared_input_names: HashSet<Arc<str>>,
  pub(super) unresolved_inputs: HashSet<Arc<str>>,
  /// Fresh variables whose prepared binding is a peer upper bound strictly
  /// wider than some contributor, such as `Scalar` from `Number` and `Scalar`.
  pub(super) widened_inputs: HashSet<Arc<str>>,
  pub(super) caller_capabilities: Option<Arc<TypeBindings>>,
  pub(super) renamed_where_bounds: Vec<CalcitGenericBound>,
}

pub(crate) fn lookup_type_var_binding<'a>(map: &'a TypeBindings, name: &str) -> Option<&'a Arc<CalcitTypeAnnotation>> {
  let bare = CalcitTypeAnnotation::canonical_type_var_name(name);
  map
    .get(bare)
    .or_else(|| map.get(name))
    .or_else(|| map.get(format!("'{bare}").as_str()))
}

pub(crate) fn insert_type_var_binding(map: &mut TypeBindings, raw_name: &Arc<str>, ty: Arc<CalcitTypeAnnotation>) {
  let bare = CalcitTypeAnnotation::canonical_type_var_name(raw_name);
  map.insert(raw_name.clone(), ty.clone());
  map.insert(Arc::from(bare), ty.clone());
  map.insert(Arc::from(format!("'{bare}")), ty);
}

pub(crate) fn build_type_var_subst(generics: &[Arc<str>], type_args: &[Arc<CalcitTypeAnnotation>]) -> TypeBindings {
  let mut subst = TypeBindings::new();
  for (g, a) in generics.iter().zip(type_args) {
    insert_type_var_binding(&mut subst, g, a.clone());
  }
  subst
}

pub(crate) fn mentions_any_type_var(ty: &CalcitTypeAnnotation, targets: &HashSet<String>) -> bool {
  !targets.is_empty()
    && ty.any_component(|node| {
      matches!(
        node,
        CalcitTypeAnnotation::TypeVar(v) if targets.contains(CalcitTypeAnnotation::canonical_type_var_name(v))
      )
    })
}

pub(crate) fn lookup_type_var_bounds<'a>(
  map: &'a HashMap<Arc<str>, Vec<Arc<CalcitTrait>>>,
  name: &str,
) -> Option<&'a Vec<Arc<CalcitTrait>>> {
  map
    .get(CalcitTypeAnnotation::canonical_type_var_name(name))
    .or_else(|| map.get(name))
}

pub(crate) fn unsolved_generic_names(generics: &[Arc<str>], bindings: &TypeBindings) -> HashSet<String> {
  generics
    .iter()
    .filter(|g| lookup_type_var_binding(bindings, g).is_none())
    .map(|g| CalcitTypeAnnotation::canonical_type_var_name(g).to_owned())
    .collect()
}

/// Collect canonical bare type-variable names occurring anywhere inside `ty`.
pub(crate) fn collect_bare_type_var_names(ty: &CalcitTypeAnnotation, out: &mut HashSet<Arc<str>>) {
  ty.walk_components(&mut |node| {
    if let CalcitTypeAnnotation::TypeVar(name) = node {
      out.insert(Arc::from(CalcitTypeAnnotation::canonical_type_var_name(name)));
    }
    true
  });
}

/// Collect raw `TypeVar` names occurring anywhere inside `ty`.
pub(crate) fn collect_raw_type_var_names(ty: &CalcitTypeAnnotation, out: &mut HashSet<Arc<str>>) {
  ty.walk_components(&mut |node| {
    if let CalcitTypeAnnotation::TypeVar(name) = node {
      out.insert(name.clone());
    }
    true
  });
}

/// Collect both raw and canonical bare `TypeVar` names occurring in a template.
pub(crate) fn collect_template_type_var_names(ty: &CalcitTypeAnnotation, out: &mut HashSet<Arc<str>>) {
  ty.walk_components(&mut |node| {
    if let CalcitTypeAnnotation::TypeVar(name) = node {
      out.insert(name.clone());
      out.insert(Arc::from(CalcitTypeAnnotation::canonical_type_var_name(name)));
    }
    true
  });
}

/// Resolver callbacks for structural generic template matching ([`bind_generic_vars_with`]).
/// Allows both self-contained `CoreLintEnv` (without global caches) and `typed_ir`
/// lowering to share one structural traversal over [`CalcitTypeAnnotation`].
pub(crate) trait GenericBindContext {
  fn unfold_template(&self, ty: &CalcitTypeAnnotation) -> Arc<CalcitTypeAnnotation>;
  fn unfold_actual(&self, ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation>;
  fn resolve_struct_args(
    &self,
    raw_actual: &Arc<CalcitTypeAnnotation>,
    unfolded_actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Vec<Arc<CalcitTypeAnnotation>>>;
  fn resolve_enum_args(
    &self,
    raw_actual: &Arc<CalcitTypeAnnotation>,
    unfolded_actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Vec<Arc<CalcitTypeAnnotation>>>;
  fn resolve_fn(
    &self,
    raw_actual: &Arc<CalcitTypeAnnotation>,
    unfolded_actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Arc<CalcitFnTypeAnnotation>>;
  /// Combine an existing binding for a type variable with a new occurrence.
  /// Returning `None` rejects the binding as conflicting.
  fn merge_binding(
    &self,
    existing: &Arc<CalcitTypeAnnotation>,
    actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Arc<CalcitTypeAnnotation>>;
  /// Whether a template `TypeVar` should be bound (e.g. restricted to declared `generics`).
  fn should_bind_var(&self, name: &str) -> bool;
  /// Whether a bare `Dynamic` actual should be skipped instead of bound.
  fn skip_dynamic_actual(&self) -> bool {
    false
  }
  /// Whether `Nullable(T)` unwraps non-nullable actuals, `Tuple` binds against `List`,
  /// and argument slices zip leniently.
  fn lenient_container_match(&self) -> bool {
    false
  }
}

/// Match `template` against `actual` to bind generic variables via `ctx`.
pub(crate) fn bind_generic_vars_with<C: GenericBindContext>(
  ctx: &C,
  template: &CalcitTypeAnnotation,
  actual: &Arc<CalcitTypeAnnotation>,
  bindings: &mut TypeBindings,
) -> bool {
  let (u_tmpl, u_act) = (ctx.unfold_template(template), ctx.unfold_actual(actual));
  let lenient = ctx.lenient_container_match();
  let bind_slice = |ts: &[Arc<CalcitTypeAnnotation>], acts: &[Arc<CalcitTypeAnnotation>], b: &mut TypeBindings| {
    (lenient || ts.len() == acts.len()) && ts.iter().zip(acts).all(|(t, a)| bind_generic_vars_with(ctx, t, a, b))
  };
  match (u_tmpl.as_ref(), u_act.as_ref()) {
    (CalcitTypeAnnotation::TypeVar(name), _) if ctx.should_bind_var(name) => {
      if ctx.skip_dynamic_actual() && matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic) {
        return true;
      }
      let bound = match lookup_type_var_binding(bindings, name) {
        Some(existing)
          if existing == actual
            || matches!(
              (existing.as_ref(), actual.as_ref()),
              (CalcitTypeAnnotation::TypeVar(a), CalcitTypeAnnotation::TypeVar(b))
                if a.trim_start_matches('\'') == b.trim_start_matches('\'')
            ) =>
        {
          return true;
        }
        Some(existing) => match ctx.merge_binding(existing, actual) {
          Some(joined) => joined,
          None => return false,
        },
        None => actual.clone(),
      };
      insert_type_var_binding(bindings, name, bound);
      true
    }
    (CalcitTypeAnnotation::List(t), CalcitTypeAnnotation::List(a))
    | (CalcitTypeAnnotation::Set(t), CalcitTypeAnnotation::Set(a))
    | (CalcitTypeAnnotation::Ref(t, _), CalcitTypeAnnotation::Ref(a, _))
    | (CalcitTypeAnnotation::BufList(t), CalcitTypeAnnotation::BufList(a))
    | (CalcitTypeAnnotation::Nullable(t), CalcitTypeAnnotation::Nullable(a)) => bind_generic_vars_with(ctx, t, a, bindings),
    (CalcitTypeAnnotation::Nullable(t), _) if lenient => bind_generic_vars_with(ctx, t, &u_act, bindings),
    (CalcitTypeAnnotation::List(t), CalcitTypeAnnotation::Tuple(slots)) => {
      CalcitTypeAnnotation::homogeneous_tuple_item(slots).is_none_or(|e| bind_generic_vars_with(ctx, t, e, bindings))
    }
    (CalcitTypeAnnotation::Variadic(t), _) => bind_generic_vars_with(ctx, t, actual, bindings),
    (CalcitTypeAnnotation::Map(tk, tv), CalcitTypeAnnotation::Map(ak, av)) => {
      bind_generic_vars_with(ctx, tk, ak, bindings) && bind_generic_vars_with(ctx, tv, av, bindings)
    }
    (CalcitTypeAnnotation::Tuple(ts), CalcitTypeAnnotation::Tuple(acts)) if lenient || ts.len() == acts.len() => {
      bind_slice(ts, acts, bindings)
    }
    (CalcitTypeAnnotation::Tuple(ts), CalcitTypeAnnotation::List(elem_a)) if lenient => {
      ts.iter().all(|t| bind_generic_vars_with(ctx, t, elem_a, bindings))
    }
    (CalcitTypeAnnotation::AssocType(base, assoc, t_args), _) => {
      let proj =
        CalcitTypeAnnotation::project_associated_type_with_args(base.substitute_type_vars(bindings), assoc.clone(), t_args.clone());
      // Only re-enter template matching when projection actually reduced the outer
      // associated type. If `base` merely substituted to a caller type variable
      // (leaving `AssocType(U, assoc, ..)`), recursing on `proj` would treat `U`
      // as a template variable instead of matching `base` against `u_act`.
      if !matches!(proj.as_ref(), CalcitTypeAnnotation::AssocType(_, pa, _) if pa == assoc) && proj.as_ref() != u_tmpl.as_ref() {
        return bind_generic_vars_with(ctx, &proj, actual, bindings);
      }
      if let CalcitTypeAnnotation::AssocType(ab, aa, a_args) = u_act.as_ref()
        && assoc == aa
        && t_args.len() == a_args.len()
      {
        return bind_generic_vars_with(ctx, base, ab, bindings) && bind_slice(t_args, a_args, bindings);
      }
      true
    }
    (CalcitTypeAnnotation::Struct(_, t_args) | CalcitTypeAnnotation::Enum(_, t_args) | CalcitTypeAnnotation::TypeRef(_, t_args), _)
      if !t_args.is_empty() =>
    {
      if lenient
        && matches!(
          u_tmpl.as_ref(),
          CalcitTypeAnnotation::Enum(_, _) | CalcitTypeAnnotation::TypeRef(_, _)
        )
        && matches!(actual.as_ref(), CalcitTypeAnnotation::Enum(_, a) if a.is_empty())
      {
        let never = Arc::new(CalcitTypeAnnotation::Never);
        return t_args.iter().all(|t| bind_generic_vars_with(ctx, t, &never, bindings));
      }
      let a_args = match u_tmpl.as_ref() {
        CalcitTypeAnnotation::Struct(_, _) => ctx.resolve_struct_args(actual, &u_act),
        CalcitTypeAnnotation::Enum(_, _) => ctx.resolve_enum_args(actual, &u_act),
        _ => ctx
          .resolve_struct_args(actual, &u_act)
          .or_else(|| ctx.resolve_enum_args(actual, &u_act)),
      };
      a_args
        .filter(|a| lenient || t_args.len() == a.len())
        .is_none_or(|a| bind_slice(t_args, &a, bindings))
    }
    (CalcitTypeAnnotation::Fn(ts), _) => ctx
      .resolve_fn(actual, &u_act)
      .filter(|a| lenient || ts.arg_types.len() == a.arg_types.len())
      .is_none_or(|a| {
        bind_slice(&ts.arg_types, &a.arg_types, bindings) && bind_generic_vars_with(ctx, &ts.return_type, &a.return_type, bindings)
      }),
    _ => true,
  }
}

/// Outcome of a structural container/nominal type join ([`join_structural_with`]).
pub(crate) enum StructuralJoinOutcome {
  /// The two types do not share a joinable structural head; caller may try fallback rules.
  NotApplicable,
  /// Structural heads matched and all children joined successfully.
  Joined(Arc<CalcitTypeAnnotation>),
  /// Structural heads matched, but at least one child failed to join.
  Incompatible,
}

impl StructuralJoinOutcome {
  pub(crate) fn into_joined(self) -> Option<Arc<CalcitTypeAnnotation>> {
    match self {
      Self::Joined(ty) => Some(ty),
      Self::NotApplicable | Self::Incompatible => None,
    }
  }
}

/// Resolver callbacks for structural container/nominal type joining ([`join_structural_with`]).
/// Shared by surface `if`-branch merging, `join_never_types`, Typed IR branch
/// refinement, and CoreLint's expected-type-guided lattice join.
pub(crate) trait StructuralJoinContext {
  fn join_child(
    &self,
    expected: Option<&Arc<CalcitTypeAnnotation>>,
    left: &Arc<CalcitTypeAnnotation>,
    right: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Arc<CalcitTypeAnnotation>>;

  fn join_container_child(
    &self,
    expected: Option<&Arc<CalcitTypeAnnotation>>,
    left: &Arc<CalcitTypeAnnotation>,
    right: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    self.join_child(expected, left, right)
  }

  fn join_nominal(
    &self,
    expected: Option<&Arc<CalcitTypeAnnotation>>,
    left: &Arc<CalcitTypeAnnotation>,
    right: &Arc<CalcitTypeAnnotation>,
  ) -> StructuralJoinOutcome {
    let _ = (expected, left, right);
    StructuralJoinOutcome::NotApplicable
  }

  fn match_type_ref_names(&self, left: &Arc<CalcitTypeAnnotation>, n1: &str, right: &Arc<CalcitTypeAnnotation>, n2: &str) -> bool {
    let _ = (left, n1, right, n2);
    false
  }

  fn allow_tuple_join(&self) -> bool {
    true
  }

  fn allow_nullable_join(&self) -> bool {
    true
  }

  fn allow_asymmetric_nullable_join(&self) -> bool {
    false
  }

  fn allow_empty_type_ref_args(&self) -> bool {
    true
  }
}

/// Join two equal-length type-argument slices elementwise via `join_one`,
/// honoring an optional expected slice of the same length.
#[allow(clippy::rc_buffer)]
pub(crate) fn join_type_slices_with(
  exp: Option<&[Arc<CalcitTypeAnnotation>]>,
  left: &[Arc<CalcitTypeAnnotation>],
  right: &[Arc<CalcitTypeAnnotation>],
  mut join_one: impl FnMut(
    Option<&Arc<CalcitTypeAnnotation>>,
    &Arc<CalcitTypeAnnotation>,
    &Arc<CalcitTypeAnnotation>,
  ) -> Option<Arc<CalcitTypeAnnotation>>,
) -> Option<Arc<Vec<Arc<CalcitTypeAnnotation>>>> {
  if left.len() != right.len() || exp.is_some_and(|e| e.len() != left.len()) {
    return None;
  }
  left
    .iter()
    .zip(right)
    .enumerate()
    .map(|(i, (x, y))| join_one(exp.map(|e| &e[i]), x, y))
    .collect::<Option<Vec<_>>>()
    .map(Arc::new)
}

/// Join two nominal types belonging to the same family (e.g. two `Struct`s or two `Enum`s)
/// by resolving both sides, checking nominal identity, aligning optional expected type arguments,
/// and joining type-argument slices elementwise.
#[allow(clippy::too_many_arguments)]
pub(crate) fn join_nominal_family<D, A: AsRef<Vec<Arc<CalcitTypeAnnotation>>>>(
  u_exp: Option<&Arc<CalcitTypeAnnotation>>,
  u_l: &Arc<CalcitTypeAnnotation>,
  u_r: &Arc<CalcitTypeAnnotation>,
  resolve: impl Fn(&Arc<CalcitTypeAnnotation>) -> Option<(D, A)>,
  same_id: impl Fn(&D, &D) -> bool,
  wrap: impl FnOnce(D, Arc<Vec<Arc<CalcitTypeAnnotation>>>) -> CalcitTypeAnnotation,
  join_one: impl FnMut(
    Option<&Arc<CalcitTypeAnnotation>>,
    &Arc<CalcitTypeAnnotation>,
    &Arc<CalcitTypeAnnotation>,
  ) -> Option<Arc<CalcitTypeAnnotation>>,
) -> StructuralJoinOutcome {
  let Some((d1, a1)) = resolve(u_l) else {
    return StructuralJoinOutcome::NotApplicable;
  };
  let Some((d2, a2)) = resolve(u_r) else {
    return StructuralJoinOutcome::NotApplicable;
  };
  if !same_id(&d1, &d2) {
    return StructuralJoinOutcome::NotApplicable;
  }
  let exp_args = match u_exp {
    Some(exp) => match resolve(exp).filter(|(de, _)| same_id(de, &d1)) {
      Some((_, ea)) => Some(ea),
      None => return StructuralJoinOutcome::Incompatible,
    },
    None => None,
  };
  join_type_slices_with(
    exp_args.as_ref().map(|v| v.as_ref().as_slice()),
    a1.as_ref().as_slice(),
    a2.as_ref().as_slice(),
    join_one,
  )
  .map(|args| StructuralJoinOutcome::Joined(Arc::new(wrap(d1, args))))
  .unwrap_or(StructuralJoinOutcome::Incompatible)
}

/// Componentwise structural join over nominal types, `List`, `Set`, `Map`,
/// `Tuple`, `Nullable`, and matching `TypeRef` applications.
pub(crate) fn join_structural_with<C: StructuralJoinContext>(
  ctx: &C,
  expected: Option<&Arc<CalcitTypeAnnotation>>,
  left: &Arc<CalcitTypeAnnotation>,
  right: &Arc<CalcitTypeAnnotation>,
) -> StructuralJoinOutcome {
  match ctx.join_nominal(expected, left, right) {
    StructuralJoinOutcome::NotApplicable => {}
    outcome => return outcome,
  }
  let wrap = |opt: Option<CalcitTypeAnnotation>| match opt {
    Some(ty) => StructuralJoinOutcome::Joined(Arc::new(ty)),
    None => StructuralJoinOutcome::Incompatible,
  };
  let exp = expected.map(Arc::as_ref);
  match (left.as_ref(), right.as_ref(), exp) {
    (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b), None) => {
      wrap(ctx.join_container_child(None, a, b).map(CalcitTypeAnnotation::List))
    }
    (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(b), Some(CalcitTypeAnnotation::List(e))) => {
      wrap(ctx.join_container_child(Some(e), a, b).map(CalcitTypeAnnotation::List))
    }
    (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b), None) => {
      wrap(ctx.join_container_child(None, a, b).map(CalcitTypeAnnotation::Set))
    }
    (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(b), Some(CalcitTypeAnnotation::Set(e))) => {
      wrap(ctx.join_container_child(Some(e), a, b).map(CalcitTypeAnnotation::Set))
    }
    (CalcitTypeAnnotation::Map(k1, v1), CalcitTypeAnnotation::Map(k2, v2), None) => wrap(
      ctx
        .join_container_child(None, k1, k2)
        .and_then(|k| ctx.join_container_child(None, v1, v2).map(|v| CalcitTypeAnnotation::Map(k, v))),
    ),
    (CalcitTypeAnnotation::Map(k1, v1), CalcitTypeAnnotation::Map(k2, v2), Some(CalcitTypeAnnotation::Map(ke, ve))) => wrap(
      ctx
        .join_container_child(Some(ke), k1, k2)
        .and_then(|k| ctx.join_container_child(Some(ve), v1, v2).map(|v| CalcitTypeAnnotation::Map(k, v))),
    ),
    (CalcitTypeAnnotation::Tuple(t1), CalcitTypeAnnotation::Tuple(t2), None) if ctx.allow_tuple_join() => {
      if t1.len() != t2.len() {
        return StructuralJoinOutcome::NotApplicable;
      }
      wrap(join_type_slices_with(None, t1, t2, |e, a, b| ctx.join_child(e, a, b)).map(CalcitTypeAnnotation::Tuple))
    }
    (CalcitTypeAnnotation::Tuple(t1), CalcitTypeAnnotation::Tuple(t2), Some(CalcitTypeAnnotation::Tuple(te)))
      if ctx.allow_tuple_join() =>
    {
      if t1.len() != t2.len() || te.len() != t1.len() {
        return StructuralJoinOutcome::NotApplicable;
      }
      wrap(join_type_slices_with(Some(te), t1, t2, |e, a, b| ctx.join_child(e, a, b)).map(CalcitTypeAnnotation::Tuple))
    }
    (CalcitTypeAnnotation::Nullable(a), CalcitTypeAnnotation::Nullable(b), None) if ctx.allow_nullable_join() => {
      wrap(ctx.join_child(None, a, b).map(CalcitTypeAnnotation::Nullable))
    }
    (CalcitTypeAnnotation::Nullable(a), CalcitTypeAnnotation::Nullable(b), Some(CalcitTypeAnnotation::Nullable(e)))
      if ctx.allow_nullable_join() =>
    {
      wrap(ctx.join_child(Some(e), a, b).map(CalcitTypeAnnotation::Nullable))
    }
    (CalcitTypeAnnotation::Nullable(a), o, None) | (o, CalcitTypeAnnotation::Nullable(a), None)
      if ctx.allow_asymmetric_nullable_join() && !matches!(o, CalcitTypeAnnotation::Nil) =>
    {
      let other = if matches!(left.as_ref(), CalcitTypeAnnotation::Nullable(_)) {
        right
      } else {
        left
      };
      wrap(ctx.join_child(None, a, other).map(CalcitTypeAnnotation::Nullable))
    }
    (CalcitTypeAnnotation::Nullable(a), o, Some(CalcitTypeAnnotation::Nullable(e)))
    | (o, CalcitTypeAnnotation::Nullable(a), Some(CalcitTypeAnnotation::Nullable(e)))
      if ctx.allow_asymmetric_nullable_join() && !matches!(o, CalcitTypeAnnotation::Nil) =>
    {
      let other = if matches!(left.as_ref(), CalcitTypeAnnotation::Nullable(_)) {
        right
      } else {
        left
      };
      wrap(ctx.join_child(Some(e), a, other).map(CalcitTypeAnnotation::Nullable))
    }
    (CalcitTypeAnnotation::TypeRef(n1, a1), CalcitTypeAnnotation::TypeRef(n2, a2), None)
      if a1.len() == a2.len()
        && (ctx.allow_empty_type_ref_args() || !a1.is_empty())
        && ctx.match_type_ref_names(left, n1, right, n2) =>
    {
      wrap(
        join_type_slices_with(None, a1, a2, |e, a, b| ctx.join_child(e, a, b))
          .map(|args| CalcitTypeAnnotation::TypeRef(n1.clone(), args)),
      )
    }
    _ => StructuralJoinOutcome::NotApplicable,
  }
}

/// Instantiate a polymorphic callback `poly` against an expected parameter signature,
/// using `bind_template` for generic template matching and `where_bounds_ok`
/// to verify instantiated `:where` constraints.
#[allow(clippy::too_many_arguments)]
pub(crate) fn instantiate_poly_fn_with(
  poly: &CalcitFnTypeAnnotation,
  expected: &CalcitFnTypeAnnotation,
  unsolved: &HashSet<String>,
  arg_slot: usize,
  allow_decode_dyn: bool,
  allow_unbound_cb_params: bool,
  bind_template: impl Fn(&CalcitTypeAnnotation, &Arc<CalcitTypeAnnotation>, &[Arc<str>], &mut TypeBindings) -> bool,
  where_bounds_ok: impl FnOnce(&[CalcitGenericBound], &TypeBindings) -> bool,
) -> Option<CalcitFnTypeAnnotation> {
  let (fresh_sig, fresh_names) = poly.freshen_generics(&format!("#cb{arg_slot}_"), false, false);
  let can_bind = |t: &CalcitTypeAnnotation| !mentions_any_type_var(t, unsolved) && (allow_decode_dyn || !t.contains_dynamic());
  let mut bindings = HashMap::new();
  for (idx, exp_p) in expected.arg_types.iter().enumerate() {
    if can_bind(exp_p) {
      let Some(tmpl) = fresh_sig.expected_arg_type(idx) else {
        break;
      };
      if !bind_template(tmpl, exp_p, &fresh_names, &mut bindings) {
        return None;
      }
    }
  }
  if can_bind(&expected.return_type)
    && !expected.return_type.is_any_enum_family()
    && !bind_template(&fresh_sig.return_type, &expected.return_type, &fresh_names, &mut bindings)
  {
    return None;
  }
  let fresh_set: HashSet<String> = fresh_names
    .iter()
    .map(|f| CalcitTypeAnnotation::canonical_type_var_name(f).to_owned())
    .collect();
  let mut inst = fresh_sig.substitute_types(&bindings, false);
  let unbound_p = !allow_unbound_cb_params
    && inst
      .arg_types
      .iter()
      .chain(&inst.rest_type)
      .any(|a| mentions_any_type_var(a, &fresh_set));
  if mentions_any_type_var(&inst.return_type, &fresh_set) || unbound_p || !where_bounds_ok(&fresh_sig.where_bounds, &bindings) {
    return None;
  }
  inst.generics = Arc::new(vec![]);
  inst.where_bounds = Arc::new(vec![]);
  Some(inst)
}

/// Synthesize the `Result<List<FsPath>, String>` return type for `&fs:read-dir`
/// from the supplied `result_def` and `path_def` nominal prototypes, parameterized
/// by namespace qualification and slot binding/verification callbacks.
/// Shared by preprocess (`infer_directory_result`), Typed IR (`infer_fs_read_dir_return_type`),
/// and CoreLint (`NativeFsReadDir`).
pub(crate) fn synthesize_fs_read_dir_type_with(
  result_def: &Arc<CalcitEnumDef>,
  path_def: &Arc<CalcitStructDef>,
  qualify: impl Fn(&Arc<CalcitTypeAnnotation>, &str) -> Arc<CalcitTypeAnnotation>,
  bind_and_check: impl Fn(&[(&Arc<CalcitTypeAnnotation>, &Arc<CalcitTypeAnnotation>)], &mut TypeBindings) -> bool,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if path_def.fields.len() != 1 || !path_def.where_bounds.is_empty() || !result_def.where_bounds().is_empty() {
    return None;
  }
  let text = Arc::new(CalcitTypeAnnotation::String);
  let raw_field = path_def.field_types.first()?;
  let field = match path_def.declaring_ns() {
    Some(ns) => qualify(raw_field, ns),
    None => raw_field.clone(),
  };
  let mut bindings = TypeBindings::new();
  if !bind_and_check(&[(&field, &text)], &mut bindings) {
    return None;
  }
  let path_instance = if path_def.generics.is_empty() {
    Arc::new(CalcitTypeAnnotation::struct_type(path_def.clone()))
  } else {
    let path_args = path_def
      .generics
      .iter()
      .map(|name| lookup_type_var_binding(&bindings, name).cloned())
      .collect::<Option<Vec<_>>>()?;
    Arc::new(CalcitTypeAnnotation::Struct(path_def.clone(), Arc::new(path_args)))
  };
  let children = Arc::new(CalcitTypeAnnotation::List(path_instance));
  bindings.clear();
  let mut variant_pairs: Vec<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> = Vec::with_capacity(2);
  for (tag, actual) in [("ok", children), ("err", text)] {
    let variant = result_def.find_variant_by_name(tag)?;
    let [raw_payload] = variant.payload_types() else {
      return None;
    };
    let payload = match result_def.declaring_ns() {
      Some(ns) => qualify(raw_payload, ns),
      None => raw_payload.clone(),
    };
    variant_pairs.push((payload, actual));
  }
  let pair_refs: Vec<(&Arc<CalcitTypeAnnotation>, &Arc<CalcitTypeAnnotation>)> = variant_pairs.iter().map(|(p, a)| (p, a)).collect();
  if !bind_and_check(&pair_refs, &mut bindings) {
    return None;
  }
  if result_def.generics().is_empty() {
    Some(Arc::new(CalcitTypeAnnotation::enum_type(result_def.clone())))
  } else {
    let result_args = result_def
      .generics()
      .iter()
      .map(|name| lookup_type_var_binding(&bindings, name).cloned())
      .collect::<Option<Vec<_>>>()?;
    Some(Arc::new(CalcitTypeAnnotation::Enum(result_def.clone(), Arc::new(result_args))))
  }
}

struct FsPrototypeBindCtx;

impl GenericBindContext for FsPrototypeBindCtx {
  fn unfold_template(&self, ty: &CalcitTypeAnnotation) -> Arc<CalcitTypeAnnotation> {
    Arc::new(ty.clone())
  }
  fn unfold_actual(&self, ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
    ty.clone()
  }
  fn resolve_struct_args(
    &self,
    _raw_actual: &Arc<CalcitTypeAnnotation>,
    unfolded_actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
    match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => Some(args.as_ref().clone()),
      _ => None,
    }
  }
  fn resolve_enum_args(
    &self,
    _raw_actual: &Arc<CalcitTypeAnnotation>,
    unfolded_actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
    match unfolded_actual.as_ref() {
      CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => Some(args.as_ref().clone()),
      _ => None,
    }
  }
  fn resolve_fn(
    &self,
    _raw_actual: &Arc<CalcitTypeAnnotation>,
    unfolded_actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Arc<CalcitFnTypeAnnotation>> {
    unfolded_actual.resolve_to_fn()
  }
  fn merge_binding(
    &self,
    existing: &Arc<CalcitTypeAnnotation>,
    actual: &Arc<CalcitTypeAnnotation>,
  ) -> Option<Arc<CalcitTypeAnnotation>> {
    if existing == actual {
      Some(existing.clone())
    } else if matches!(existing.as_ref(), CalcitTypeAnnotation::Never) {
      Some(actual.clone())
    } else if matches!(actual.as_ref(), CalcitTypeAnnotation::Never) {
      Some(existing.clone())
    } else {
      None
    }
  }
  fn should_bind_var(&self, _name: &str) -> bool {
    true
  }
  fn skip_dynamic_actual(&self) -> bool {
    true
  }
  fn lenient_container_match(&self) -> bool {
    true
  }
}

fn fs_read_dir_slot_accepts(expected: &CalcitTypeAnnotation, actual: &CalcitTypeAnnotation) -> bool {
  if expected == actual || matches!(expected, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Any) {
    return true;
  }
  match (expected, actual) {
    (CalcitTypeAnnotation::List(e_elem), CalcitTypeAnnotation::List(a_elem)) => {
      fs_read_dir_slot_accepts(e_elem.as_ref(), a_elem.as_ref())
    }
    (CalcitTypeAnnotation::Struct(e_def, e_args), CalcitTypeAnnotation::Struct(a_def, a_args)) => {
      (Arc::ptr_eq(e_def, a_def) || e_def.name == a_def.name)
        && e_args.len() == a_args.len()
        && e_args
          .iter()
          .zip(a_args.iter())
          .all(|(e, a)| fs_read_dir_slot_accepts(e.as_ref(), a.as_ref()))
    }
    (CalcitTypeAnnotation::TypeRef(e_name, e_args), CalcitTypeAnnotation::Struct(a_def, a_args)) => {
      (a_def.definition_ref.as_deref() == Some(e_name.as_ref()) || a_def.name.ref_str() == e_name.as_ref())
        && e_args.len() == a_args.len()
        && e_args
          .iter()
          .zip(a_args.iter())
          .all(|(e, a)| fs_read_dir_slot_accepts(e.as_ref(), a.as_ref()))
    }
    _ => false,
  }
}

/// Cache-free prototype synthesis for `&fs:read-dir` given already-unfolded
/// `(result_proto, path_proto)` annotations.
pub(crate) fn synthesize_fs_read_dir_type_from_prototypes(
  result_ty: &Arc<CalcitTypeAnnotation>,
  path_ty: &Arc<CalcitTypeAnnotation>,
  qualify: impl Fn(&Arc<CalcitTypeAnnotation>, &str) -> Arc<CalcitTypeAnnotation>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let (CalcitTypeAnnotation::EnumDef(result_def) | CalcitTypeAnnotation::Enum(result_def, _)) = result_ty.as_ref() else {
    return None;
  };
  let (CalcitTypeAnnotation::StructDef(path_def) | CalcitTypeAnnotation::Struct(path_def, _)) = path_ty.as_ref() else {
    return None;
  };
  synthesize_fs_read_dir_type_with(result_def, path_def, qualify, |pairs, bindings| {
    for (tmpl, actual) in pairs {
      let _ = bind_generic_vars_with(&FsPrototypeBindCtx, tmpl.as_ref(), actual, bindings);
    }
    pairs.iter().all(|(tmpl, actual)| {
      let substituted = CalcitTypeAnnotation::subst_type_vars_opt(tmpl, bindings);
      fs_read_dir_slot_accepts(substituted.as_ref(), actual.as_ref())
    })
  })
}

pub(super) fn type_variable_names(types: &[Arc<CalcitTypeAnnotation>]) -> HashSet<Arc<str>> {
  collect_type_variable_names(types, false)
}

pub(crate) fn free_type_variable_names(types: &[Arc<CalcitTypeAnnotation>]) -> Vec<Arc<str>> {
  let mut names = collect_type_variable_names(types, true).into_iter().collect::<Vec<_>>();
  names.sort();
  names
}

/// Recover lexical variables from checked locals, including captures of zero-argument closures.
/// Nested definitions own their parameter scopes and must not contribute binder names.
pub(crate) fn lexical_type_variables_in_forms<'a>(forms: impl IntoIterator<Item = &'a Calcit>) -> Vec<Arc<str>> {
  let mut pending = forms.into_iter().collect::<Vec<_>>();
  let mut types = vec![];
  while let Some(form) = pending.pop() {
    match form {
      Calcit::Local(local) => types.push(local.type_info.clone()),
      Calcit::List(items) => {
        if matches!(
          items.first(),
          Some(Calcit::Syntax(
            CalcitSyntax::Defn | CalcitSyntax::Defmacro | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport,
            _
          ))
        ) {
          continue;
        }
        pending.extend(items.iter());
      }
      _ => {}
    }
  }
  free_type_variable_names(&types)
}

pub(super) fn collect_type_variable_names(types: &[Arc<CalcitTypeAnnotation>], free_only: bool) -> HashSet<Arc<str>> {
  fn walk(annotation: &CalcitTypeAnnotation, free_only: bool, bound: &HashSet<Arc<str>>, names: &mut HashSet<Arc<str>>) {
    match annotation {
      CalcitTypeAnnotation::TypeVar(name) => {
        if !bound.contains(name) {
          names.insert(Arc::clone(name));
        }
      }
      CalcitTypeAnnotation::TypeRef(_, args)
      | CalcitTypeAnnotation::Struct(_, args)
      | CalcitTypeAnnotation::Enum(_, args)
      | CalcitTypeAnnotation::Tuple(args) => {
        for ty in args.iter() {
          walk(ty, free_only, bound, names);
        }
      }
      CalcitTypeAnnotation::List(inner)
      | CalcitTypeAnnotation::Set(inner)
      | CalcitTypeAnnotation::Ref(inner, _)
      | CalcitTypeAnnotation::BufList(inner)
      | CalcitTypeAnnotation::Nullable(inner)
      | CalcitTypeAnnotation::Variadic(inner) => walk(inner, free_only, bound, names),
      CalcitTypeAnnotation::AssocType(base, _, args) => {
        walk(base, free_only, bound, names);
        for ty in args.iter() {
          walk(ty, free_only, bound, names);
        }
      }
      CalcitTypeAnnotation::Map(key, value) => {
        walk(key, free_only, bound, names);
        walk(value, free_only, bound, names);
      }
      CalcitTypeAnnotation::Fn(signature) => {
        let mut owned_bound;
        let active_bound = if free_only && !signature.generics.is_empty() {
          owned_bound = bound.clone();
          owned_bound.extend(signature.generics.iter().cloned());
          &owned_bound
        } else {
          bound
        };
        for ty in signature.arg_types.iter() {
          walk(ty, free_only, active_bound, names);
        }
        walk(&signature.return_type, free_only, active_bound, names);
        if let Some(guard) = &signature.guard {
          walk(guard, free_only, active_bound, names);
        }
        if let Some(rest) = &signature.rest_type {
          walk(rest, free_only, active_bound, names);
        }
        for case in signature.cases.iter() {
          walk(&CalcitTypeAnnotation::Fn(case.clone()), free_only, bound, names);
        }
      }
      _ => {}
    }
  }

  let mut names = HashSet::new();
  let empty_bound = HashSet::new();
  for ty in types {
    walk(ty, free_only, &empty_bound, &mut names);
  }
  names
}

impl CallTypeProof {
  /// Starts a proof for one call: each callee generic is renamed to a fresh
  /// variable so caller variables with the same name stay distinct and rigid.
  pub(crate) fn new(generics: &[Arc<str>], expected: &[Arc<CalcitTypeAnnotation>], actual: &[Arc<CalcitTypeAnnotation>]) -> Self {
    if generics.is_empty() {
      return Self::default();
    }
    let mut occupied = type_variable_names(actual);
    occupied.extend(type_variable_names(expected));
    let mut ordered = generics.to_vec();
    ordered.sort();
    ordered.dedup();
    let mut renaming = TypeBindings::new();
    let mut fresh_names = HashSet::new();
    let mut index = 0;
    for name in ordered {
      let fresh = loop {
        let candidate: Arc<str> = Arc::from(format!("#call-type:{index}"));
        index += 1;
        if occupied.insert(candidate.clone()) {
          break candidate;
        }
      };
      fresh_names.insert(fresh.clone());
      renaming.insert(name, Arc::new(CalcitTypeAnnotation::TypeVar(fresh)));
    }
    Self {
      renaming,
      bindings: TypeBindings::new(),
      fresh_names,
      prepared_input_names: HashSet::new(),
      unresolved_inputs: HashSet::new(),
      widened_inputs: HashSet::new(),
      caller_capabilities: None,
      renamed_where_bounds: Vec::new(),
    }
  }

  pub(crate) fn with_caller_capabilities(mut self, capabilities: Option<Arc<TypeBindings>>) -> Self {
    self.caller_capabilities = capabilities;
    self
  }

  pub(crate) fn with_where_bounds(mut self, bounds: &[CalcitGenericBound]) -> Self {
    if !bounds.is_empty() {
      self.renamed_where_bounds = bounds
        .iter()
        .map(|bound| {
          let renamed_name = self
            .renaming
            .get(&bound.name)
            .and_then(|ty| match ty.as_ref() {
              CalcitTypeAnnotation::TypeVar(fresh) => Some(fresh.clone()),
              _ => None,
            })
            .unwrap_or_else(|| bound.name.clone());
          CalcitGenericBound {
            name: renamed_name,
            traits: bound.traits.clone(),
          }
        })
        .collect();
    }
    self
  }

  pub(super) fn collect_prepared_constraints<'a>(
    &self,
    inputs: impl IntoIterator<Item = (&'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation)>,
  ) -> HashMap<Arc<str>, Vec<Arc<CalcitTypeAnnotation>>> {
    let mut constraints: HashMap<Arc<str>, Vec<Arc<CalcitTypeAnnotation>>> = HashMap::new();
    for (actual, expected) in inputs {
      // A polymorphic callback owns its quantifiers. Its existing contextual
      // instantiation below must run before its output can become evidence.
      if matches!((actual, expected), (CalcitTypeAnnotation::Fn(actual), CalcitTypeAnnotation::Fn(_))
        if !actual.generics.is_empty())
      {
        continue;
      }
      let expected = expected.substitute_type_vars(&self.renaming);
      let mut independent = TypeBindings::new();
      if actual
        .prove_available_bindings_for_fresh(&expected, &mut independent, &self.fresh_names)
        .is_mismatch()
        || independent.keys().any(|name| !self.fresh_names.contains(name))
      {
        continue;
      }
      for (name, evidence) in independent {
        constraints.entry(name).or_default().push(evidence);
      }
    }
    constraints
  }

  /// Returns the closed meta-type annotation shared by all entries when every
  /// peer describes the same runtime definition kind (`StructDef`, `EnumDef`,
  /// `Trait`, or `Impl`), without ever widening across unrelated kinds.
  pub(super) fn closed_definition_supertype(evidence: &[Arc<CalcitTypeAnnotation>]) -> Option<Arc<CalcitTypeAnnotation>> {
    let kind_of = |annotation: &CalcitTypeAnnotation| -> Option<OpenTypeFamily> {
      match annotation {
        CalcitTypeAnnotation::StructDef(_) | CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::StructDef) => {
          Some(OpenTypeFamily::StructDef)
        }
        CalcitTypeAnnotation::EnumDef(_) | CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::EnumDef) => Some(OpenTypeFamily::EnumDef),
        CalcitTypeAnnotation::TraitDef(_) | CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::TraitDef) => {
          Some(OpenTypeFamily::TraitDef)
        }
        CalcitTypeAnnotation::ImplDef(_) | CalcitTypeAnnotation::OpenFamily(OpenTypeFamily::ImplDef) => Some(OpenTypeFamily::ImplDef),
        _ => None,
      }
    };
    let first_kind = kind_of(evidence.first()?.as_ref())?;
    if evidence.iter().all(|item| kind_of(item.as_ref()) == Some(first_kind)) {
      Some(Arc::new(CalcitTypeAnnotation::OpenFamily(first_kind)))
    } else {
      None
    }
  }

  pub(super) fn reconcile_prepared_constraints(&mut self, constraints: HashMap<Arc<str>, Vec<Arc<CalcitTypeAnnotation>>>) {
    let rigidly_proves = |actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation| {
      Self::default()
        .with_caller_capabilities(self.caller_capabilities.clone())
        .prove(actual, expected)
        .is_proven()
    };
    for (name, evidence) in constraints {
      // A single non-reflexive producer needs no peer reconciliation. Leave
      // its first bind to argument proof: storing a nominal trait value in T
      // is not a claim that it implements that same trait as a capability.
      if evidence.len() == 1 && !rigidly_proves(&evidence[0], &evidence[0]) {
        continue;
      }
      // A possible upper bound can replace the previous candidate only when
      // it accepts it. Checking all contributors at the end is linear and also
      // handles an explicit open producer appearing after incompatible peers.
      let mut candidate = evidence[0].clone();
      for actual in evidence.iter().skip(1) {
        if rigidly_proves(&candidate, actual) {
          candidate = actual.clone();
        } else if let Some(joined) = CalcitTypeAnnotation::join_never_types(&candidate, actual)
          && rigidly_proves(&candidate, &joined)
          && rigidly_proves(actual, &joined)
        {
          candidate = joined;
        }
      }
      let definition_evidence: Vec<_> = evidence
        .iter()
        .filter(|actual| !matches!(actual.as_ref(), CalcitTypeAnnotation::Never))
        .cloned()
        .collect();
      if evidence.iter().all(|actual| rigidly_proves(actual, &candidate)) {
        // Only a closed common bound may widen an earlier argument: an open
        // peer such as `Map Tag Dynamic` must not relax a narrower contract.
        if !candidate.mentions_dynamic() && evidence.iter().any(|actual| !rigidly_proves(&candidate, actual)) {
          self.widened_inputs.insert(name.clone());
        }
        self.bindings.insert(name, candidate);
      } else if let Some(supertype) = Self::closed_definition_supertype(&definition_evidence)
        && evidence.iter().all(|actual| rigidly_proves(actual, &supertype))
      {
        // Distinct definition values (`StructDef`, `EnumDef`, `Trait`, `Impl`)
        // share their closed meta-type contract (`&core-def-impls`) when compared
        // or merged across two definitions.
        self.widened_inputs.insert(name.clone());
        self.bindings.insert(name, supertype);
      } else {
        // Keep unrelated projections available, but no later speculative
        // argument match may expose a conflicted narrow binding as a result.
        self.unresolved_inputs.insert(name);
      }
    }
  }

  /// Prepare one invocation from independent input evidence before checking it.
  /// A common bound must be one of the actual annotations and accept every
  /// contributor under rigid proof; incompatible peers never invent Dynamic.
  /// Argument proof still checks variance, invariant references and bounds.
  pub(crate) fn prepare_inputs<'a>(&mut self, inputs: impl IntoIterator<Item = (&'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation)>) {
    if self.fresh_names.is_empty() {
      return;
    }
    let constraints = self.collect_prepared_constraints(inputs);
    self.prepared_input_names.extend(constraints.keys().cloned());
    self.reconcile_prepared_constraints(constraints);
  }

  /// Prepare deferred fallback evidence (such as output-only callback returns)
  /// only for callee variables that received no primary input evidence.
  pub(crate) fn prepare_deferred_inputs<'a>(
    &mut self,
    inputs: impl IntoIterator<Item = (&'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation)>,
  ) {
    if self.fresh_names.is_empty() {
      return;
    }
    let mut constraints = self.collect_prepared_constraints(inputs);
    constraints.retain(|name, _| {
      let only_never = self
        .bindings
        .get(name)
        .is_some_and(|bound| matches!(bound.as_ref(), CalcitTypeAnnotation::Never));
      ((!self.prepared_input_names.contains(name) && !self.bindings.contains_key(name)) || only_never)
        && !self.unresolved_inputs.contains(name)
    });
    self.reconcile_prepared_constraints(constraints);
  }

  /// Proves one argument against its expected contract, binding only fresh
  /// callee variables; a binding that would specialize a caller variable needs
  /// a boundary. Bindings are kept only when the argument is not a mismatch.
  pub(crate) fn prove(&mut self, actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation) -> TypeProof {
    if let CalcitTypeAnnotation::TypeVar(name) = expected
      && let Some(fresh) = self.renaming.get(name)
      && let CalcitTypeAnnotation::TypeVar(fresh_name) = fresh.as_ref()
    {
      // A payload-free argument can transport bottom through a generic call.
      // It supplies no constraint on later peers and never binds caller slots.
      if matches!(actual, CalcitTypeAnnotation::Never) {
        self.bindings.entry(fresh_name.clone()).or_insert_with(|| NEVER_TYPE.clone());
        return TypeProof::Proven;
      }
      if self
        .bindings
        .get(fresh_name)
        .is_some_and(|bound| matches!(bound.as_ref(), CalcitTypeAnnotation::Never))
      {
        self.bindings.remove(fresh_name);
      }
    }
    // A direct, callee-owned generic can transport an explicitly open value.
    // Do not retain a concrete result inferred from an earlier peer argument.
    // Captured caller variables and nested concrete contracts are not transport.
    if matches!(actual, CalcitTypeAnnotation::Dynamic)
      && let CalcitTypeAnnotation::TypeVar(name) = expected
      && let Some(fresh) = self.renaming.get(name)
      && let CalcitTypeAnnotation::TypeVar(fresh_name) = fresh.as_ref()
    {
      // Keep a relation to a caller variable recorded by an earlier argument;
      // the open value transports through it without erasing that relation.
      let captured_caller = self
        .bindings
        .get(fresh_name)
        .is_some_and(|bound| matches!(bound.as_ref(), CalcitTypeAnnotation::TypeVar(name) if !self.fresh_names.contains(name)));
      if !captured_caller {
        self.bindings.insert(fresh_name.clone(), DYNAMIC_TYPE.clone());
      }
      return TypeProof::Proven;
    }
    let requires_universal_callback = matches!(
      (actual, expected),
      (CalcitTypeAnnotation::Fn(actual), CalcitTypeAnnotation::Fn(expected))
        if actual.generics.is_empty() && !expected.generics.is_empty()
    );
    let expected = if requires_universal_callback && let CalcitTypeAnnotation::Fn(signature) = expected {
      CalcitTypeAnnotation::Fn(Arc::new(signature.with_lexical_binders())).substitute_free_type_vars(&self.renaming)
    } else {
      expected.substitute_free_type_vars(&self.renaming)
    };
    let expected = if !self.renamed_where_bounds.is_empty()
      && expected.any_component(|node| matches!(node, CalcitTypeAnnotation::AssocType(_, _, _)))
    {
      expected.substitute_type_vars_with_where_bounds(&self.bindings, &self.renamed_where_bounds)
    } else {
      expected
    };
    if matches!(actual, CalcitTypeAnnotation::TypeVar(name)
      if self.caller_capabilities.as_deref().is_some_and(|items| items.contains_key(name)))
    {
      let required = expected.substitute_type_vars(&self.bindings);
      // A bound provides an interface, not a replacement for the caller's
      // identity. Only trait obligations may consume this evidence.
      if proves_trait_bound(actual, &required, self.caller_capabilities.as_deref()) {
        return TypeProof::Proven;
      }
    }
    let instantiated_actual;
    let actual = if let (CalcitTypeAnnotation::Fn(actual_signature), CalcitTypeAnnotation::Fn(expected_signature)) =
      (actual, expected.as_ref())
      && !actual_signature.generics.is_empty()
    {
      let expected_inputs = expected_signature
        .arg_types
        .iter()
        .map(|input| input.substitute_type_vars(&self.bindings))
        .collect::<Vec<_>>();
      let mut owned_types = actual_signature.arg_types.clone();
      owned_types.push(actual_signature.return_type.clone());
      owned_types.extend(actual_signature.rest_type.iter().cloned());
      let mut contextual_types = expected_inputs.clone();
      contextual_types.extend(
        expected_signature
          .rest_type
          .iter()
          .map(|rest| rest.substitute_type_vars(&self.bindings)),
      );
      if !expected_signature.generics.is_empty() {
        contextual_types.push(expected_signature.return_type.substitute_type_vars(&self.bindings));
      }
      let mut callback_proof = Self::new(&actual_signature.generics, &owned_types, &contextual_types)
        .with_caller_capabilities(self.caller_capabilities.clone());
      for (index, input) in expected_inputs.iter().enumerate() {
        let Some(parameter) = actual_signature.arg_types.get(index).or(actual_signature.rest_type.as_ref()) else {
          return TypeProof::Mismatch;
        };
        let proof = callback_proof.prove(input, parameter);
        if !proof.is_proven() {
          return proof;
        }
      }
      if let Some(expected_rest) = &expected_signature.rest_type {
        let expected_rest = expected_rest.substitute_type_vars(&self.bindings);
        match &actual_signature.rest_type {
          Some(actual_rest) => {
            let proof = callback_proof.prove(&expected_rest, actual_rest);
            if !proof.is_proven() {
              return proof;
            }
          }
          // #2612: a fixed-arity callable takes the rest values in its extra parameters.
          None => {
            for parameter in actual_signature.arg_types.iter().skip(expected_inputs.len()) {
              let proof = callback_proof.prove(&expected_rest, parameter);
              if !proof.is_proven() {
                return proof;
              }
            }
          }
        }
      }
      if !expected_signature.generics.is_empty() {
        // A universally quantified contract is not a single callback invocation.
        // Its rigid result variables can relate return-only binders without
        // erasing them to Dynamic. The final covariant result proof still runs;
        // a failed reverse constraint must not reject bottom or commit bindings.
        let mut result_proof = callback_proof.clone();
        if result_proof
          .prove(
            &expected_signature.return_type.substitute_type_vars(&self.bindings),
            &actual_signature.return_type,
          )
          .is_proven()
        {
          callback_proof = result_proof;
        }
      }
      let bound_proof = callback_proof.prove_where_bounds(&actual_signature.where_bounds, Some(&self.fresh_names));
      if !bound_proof.is_proven() {
        return bound_proof;
      }
      // Only this invocation loses its quantifiers; source metadata is unchanged.
      let mut signature = actual_signature.as_ref().clone();
      signature.generics = Arc::new(vec![]);
      signature.where_bounds = Arc::new(vec![]);
      signature.arg_types = signature
        .arg_types
        .iter()
        .map(|input| callback_proof.result_or_open(input))
        .collect();
      signature.return_type = callback_proof.result_or_open(&signature.return_type);
      signature.rest_type = signature.rest_type.as_ref().map(|rest| callback_proof.result_or_open(rest));
      instantiated_actual = CalcitTypeAnnotation::Fn(Arc::new(signature));
      &instantiated_actual
    } else {
      actual
    };
    let mut staged = self.bindings.clone();
    // Instantiate callee variables from a callback's input contract before
    // checking contravariance. Caller variables remain rigid, and the complete
    // callback (including its output) must still independently satisfy the call.
    // References do not erase the callback's input evidence. Seed only fresh
    // callee variables, then prove the original reference in both directions.
    let (mut input_actual, mut input_expected) = (actual, expected.as_ref());
    while let (CalcitTypeAnnotation::Ref(actual, _), CalcitTypeAnnotation::Ref(expected, _)) = (input_actual, input_expected) {
      (input_actual, input_expected) = (actual.as_ref(), expected.as_ref());
    }
    if let (CalcitTypeAnnotation::Fn(actual), CalcitTypeAnnotation::Fn(expected)) = (input_actual, input_expected) {
      for (actual_parameter, expected_parameter) in actual.arg_types.iter().zip(&expected.arg_types) {
        let mut candidate = staged.clone();
        if actual_parameter
          .prove_with_bindings_for_fresh(expected_parameter, &mut candidate, &self.fresh_names)
          .is_proven()
          && candidate.keys().all(|name| self.fresh_names.contains(name))
        {
          staged = candidate;
        }
      }
    }
    let proof = actual.prove_available_bindings_for_fresh(&expected, &mut staged, &self.fresh_names);
    if requires_universal_callback
      && let CalcitTypeAnnotation::Fn(signature) = expected.as_ref()
      && (matches!(proof, TypeProof::NeedsBoundary(TypeBoundaryReason::UnboundTypeVariable))
        || signature.generics.iter().any(|name| staged.contains_key(name)))
    {
      // A caller cannot instantiate the universal variables of the required callback.
      return TypeProof::Mismatch;
    }
    self.orient_variable_bindings(&mut staged);
    // A later argument cannot specialize a lexical caller variable merely
    // because the callee's fresh variable was previously bound to it.
    if staged.keys().any(|name| !self.fresh_names.contains(name)) {
      return TypeProof::NeedsBoundary(TypeBoundaryReason::UnboundTypeVariable);
    }
    if !proof.is_mismatch() {
      self.bindings = staged;
    }
    proof
  }

  /// Check obligations after input evidence has instantiated this invocation.
  pub(crate) fn prove_where_bounds(&self, bounds: &[CalcitGenericBound], pending: Option<&HashSet<Arc<str>>>) -> TypeProof {
    for bound in bounds {
      let variable = CalcitTypeAnnotation::TypeVar(bound.name.clone());
      let Some(resolved) = self.result(&variable) else {
        return TypeProof::NeedsBoundary(TypeBoundaryReason::UnboundTypeVariable);
      };
      if !proves_trait_bound(&resolved, &bound.as_type_annotation(), self.caller_capabilities.as_deref()) {
        return match resolved.as_ref() {
          CalcitTypeAnnotation::TypeVar(name) if pending.is_some_and(|names| names.contains(name)) => {
            TypeProof::NeedsBoundary(TypeBoundaryReason::UnboundTypeVariable)
          }
          CalcitTypeAnnotation::Dynamic => TypeProof::NeedsBoundary(TypeBoundaryReason::Dynamic),
          _ => TypeProof::Mismatch,
        };
      }
    }
    TypeProof::Proven
  }

  /// A contravariant position (a callback parameter, possibly nested in an
  /// invariant `Ref`) proves in the reverse direction and records a caller
  /// variable as bound to a fresh callee variable. That only equates the two;
  /// record it on the callee side so the caller variable stays rigid.
  pub(super) fn orient_variable_bindings(&self, staged: &mut TypeBindings) {
    let reversed = staged
      .iter()
      .filter(|(name, _)| !self.fresh_names.contains(*name))
      .filter_map(|(name, value)| match value.as_ref() {
        CalcitTypeAnnotation::TypeVar(fresh) if self.fresh_names.contains(fresh) => Some((name.clone(), fresh.clone())),
        _ => None,
      })
      .collect::<Vec<_>>();
    for (caller, fresh) in reversed {
      let caller_type = Arc::new(CalcitTypeAnnotation::TypeVar(caller.clone()));
      match staged.get(&fresh) {
        Some(existing) if existing.as_ref() != caller_type.as_ref() => continue,
        _ => {}
      }
      staged.remove(&caller);
      staged.insert(fresh, caller_type);
    }
  }

  /// The prepared binding of a callee generic when peer inputs widened it
  /// past an earlier, narrower argument (#2608). Argument-order checks seed
  /// it so the first argument does not fix the variable to its own type.
  pub(crate) fn widened_input_binding(&self, name: &str) -> Option<Arc<CalcitTypeAnnotation>> {
    let CalcitTypeAnnotation::TypeVar(fresh) = self.renaming.get(name)?.as_ref() else {
      return None;
    };
    if !self.widened_inputs.contains(fresh) || self.unresolved_inputs.contains(fresh) {
      return None;
    }
    self.bindings.get(fresh).cloned()
  }

  pub(crate) fn result(&self, expected: &CalcitTypeAnnotation) -> Option<Arc<CalcitTypeAnnotation>> {
    let available;
    let bindings = if self.unresolved_inputs.is_empty() {
      &self.bindings
    } else {
      available = self
        .bindings
        .iter()
        .filter(|(name, _)| !self.unresolved_inputs.contains(*name))
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect();
      &available
    };
    let resolved = expected
      .substitute_type_vars(&self.renaming)
      .substitute_type_vars_with_where_bounds(bindings, &self.renamed_where_bounds);
    if self.fresh_names.iter().any(|name| resolved.contains_type_var_named(name)) {
      None
    } else {
      Some(resolved)
    }
  }

  /// Substitute bound callee variables (and project associated types) for diagnostics,
  /// restoring any still-unbound fresh variables back to their source names.
  pub(crate) fn display_expected(&self, expected: &CalcitTypeAnnotation) -> Arc<CalcitTypeAnnotation> {
    let mut bindings = self.bindings.clone();
    for (orig, fresh_ty) in &self.renaming {
      if let CalcitTypeAnnotation::TypeVar(fresh_name) = fresh_ty.as_ref() {
        bindings
          .entry(fresh_name.clone())
          .or_insert_with(|| Arc::new(CalcitTypeAnnotation::TypeVar(orig.clone())));
      }
    }
    expected
      .substitute_type_vars(&self.renaming)
      .substitute_type_vars_with_where_bounds(&bindings, &self.renamed_where_bounds)
  }

  /// Ordinary inference retains its existing open-payload fallback; proof
  /// consumers use `result` when all callee variables must have evidence.
  pub(crate) fn result_or_open(&self, expected: &CalcitTypeAnnotation) -> Arc<CalcitTypeAnnotation> {
    let mut bindings = self.bindings.clone();
    for name in &self.fresh_names {
      if self.unresolved_inputs.contains(name) {
        bindings.insert(name.clone(), DYNAMIC_TYPE.clone());
      } else {
        bindings.entry(name.clone()).or_insert_with(|| DYNAMIC_TYPE.clone());
      }
    }
    expected
      .substitute_type_vars(&self.renaming)
      .substitute_type_vars_with_where_bounds(&bindings, &self.renamed_where_bounds)
  }
}

pub(super) const TYPE_DIAGNOSTIC_DEPTH_LIMIT: usize = 32;

pub(super) struct CompatibilityRelationGuard {
  pub(super) owns_context: bool,
}

impl Drop for CompatibilityRelationGuard {
  fn drop(&mut self) {
    if self.owns_context {
      COMPATIBILITY_RELATION_VISITS.with(|visits| visits.set(None));
    }
  }
}

pub(super) fn enter_compatibility_relation() -> CompatibilityRelationGuard {
  let owns_context = COMPATIBILITY_RELATION_VISITS.with(|visits| {
    if visits.get().is_none() {
      visits.set(Some(0));
      true
    } else {
      false
    }
  });
  CompatibilityRelationGuard { owns_context }
}

pub(super) fn consume_compatibility_relation_visit() -> bool {
  COMPATIBILITY_RELATION_VISITS.with(|visits| {
    let next = visits.get().unwrap_or(0).saturating_add(1);
    visits.set(Some(next));
    next <= TYPE_RELATION_NODE_LIMIT
  })
}

pub(super) fn with_type_relation_symbol<T>(
  stack: &'static std::thread::LocalKey<RefCell<HashSet<Arc<str>>>>,
  name: &str,
  f: impl FnOnce() -> T,
) -> Option<T> {
  struct SymbolGuard {
    stack: &'static std::thread::LocalKey<RefCell<HashSet<Arc<str>>>>,
    key: Arc<str>,
  }

  impl Drop for SymbolGuard {
    fn drop(&mut self) {
      self.stack.with(|active| {
        active.borrow_mut().remove(&self.key);
      });
    }
  }

  let key: Arc<str> = Arc::from(name.trim_start_matches('\'').trim_start_matches(':'));
  let entered = stack.with(|active| active.borrow_mut().insert(key.clone()));
  if !entered {
    return None;
  }
  let _guard = SymbolGuard { stack, key };
  Some(f())
}

/// `(actual union, expected union, proof mode)`.
pub(super) type UnionRelationKey = (Arc<str>, Arc<str>, bool);

pub(super) struct UnionRelationAssumption {
  pub(super) key: UnionRelationKey,
}

impl Drop for UnionRelationAssumption {
  fn drop(&mut self) {
    UNION_RELATION_ASSUMPTIONS.with(|active| {
      active.borrow_mut().remove(&self.key);
    });
  }
}

pub(super) fn union_relation_identity(union_def: &CalcitUnionDef) -> Arc<str> {
  match union_def.definition_ref() {
    Some(reference) => reference.clone(),
    None => Arc::from(union_def.name.ref_str()),
  }
}

/// Record that `actual` is being related to `expected`. Returns `None` when
/// the same pair is already being related further up the stack: the caller
/// then treats the pair as holding, which is the coinductive reading of a
/// recursive union. The guard removes the pair once that check finishes, so
/// sibling and later relations are unaffected.
pub(super) fn enter_union_relation_assumption(
  actual: &CalcitUnionDef,
  expected: &CalcitUnionDef,
  mode: PlainRelationMode,
) -> Option<UnionRelationAssumption> {
  let key = (
    union_relation_identity(actual),
    union_relation_identity(expected),
    matches!(mode, PlainRelationMode::Proof),
  );
  let entered = UNION_RELATION_ASSUMPTIONS.with(|active| active.borrow_mut().insert(key.clone()));
  // `then`, not `then_some`: building a guard for a pair that is already
  // active would drop it at once and remove the outer caller's entry.
  entered.then(|| UnionRelationAssumption { key })
}

pub(super) type UnionTraitKey = (Arc<str>, Option<u64>, Option<Arc<str>>, Arc<str>);

pub(super) struct UnionTraitAssumption {
  pub(super) key: UnionTraitKey,
}

impl Drop for UnionTraitAssumption {
  fn drop(&mut self) {
    UNION_TRAIT_ASSUMPTIONS.with(|active| {
      active.borrow_mut().remove(&self.key);
    });
  }
}

pub(super) fn enter_union_trait_assumption(union_def: &CalcitUnionDef, expected_trait: &CalcitTrait) -> Option<UnionTraitAssumption> {
  let key = (
    union_relation_identity(union_def),
    expected_trait.runtime_id,
    expected_trait.definition_ref.clone(),
    Arc::from(expected_trait.name.ref_str()),
  );
  let entered = UNION_TRAIT_ASSUMPTIONS.with(|active| active.borrow_mut().insert(key.clone()));
  entered.then(|| UnionTraitAssumption { key })
}

pub(super) fn type_ref_arity_resolution_key(name: &str) -> Arc<str> {
  let stripped = name.trim_start_matches('\'').trim_start_matches(':');
  if stripped.contains('/') {
    Arc::from(stripped)
  } else if let Some(namespace) = current_type_annotation_namespace() {
    Arc::from(format!("{namespace}/{stripped}"))
  } else {
    Arc::from(stripped)
  }
}

/// Compare the static data-schema identity of annotations without allowing
/// attached struct/enum impls to change nominal identity. Unlike the display
/// EDN form, this preserves qualified nested nominal definitions. Traversal is
/// iterative and pair-memoized so deep schemas and shared subgraphs are finite.
pub(crate) fn same_data_schema_annotation<'a>(actual: &'a CalcitTypeAnnotation, expected: &'a CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as Type;

  fn push_slices<'a>(worklist: &mut Vec<(&'a Type, &'a Type)>, actual: &'a [Arc<Type>], expected: &'a [Arc<Type>]) -> bool {
    if actual.len() != expected.len() {
      return false;
    }
    worklist.extend(
      actual
        .iter()
        .zip(expected.iter())
        .map(|(actual, expected)| (actual.as_ref(), expected.as_ref())),
    );
    true
  }

  fn push_struct<'a>(worklist: &mut Vec<(&'a Type, &'a Type)>, actual: &'a CalcitStructDef, expected: &'a CalcitStructDef) -> bool {
    if actual.definition_ref.is_none()
      || actual.definition_ref != expected.definition_ref
      || actual.name != expected.name
      || actual.fields != expected.fields
      || actual.generics != expected.generics
      || actual.where_bounds != expected.where_bounds
    {
      return false;
    }
    push_slices(worklist, actual.field_types.as_ref(), expected.field_types.as_ref())
  }

  fn push_enum<'a>(worklist: &mut Vec<(&'a Type, &'a Type)>, actual: &'a CalcitEnumDef, expected: &'a CalcitEnumDef) -> bool {
    if actual.definition_ref().is_none()
      || actual.definition_ref() != expected.definition_ref()
      || actual.name() != expected.name()
      || actual.generics() != expected.generics()
      || actual.where_bounds() != expected.where_bounds()
      || actual.variants().len() != expected.variants().len()
    {
      return false;
    }
    for (actual, expected) in actual.variants().iter().zip(expected.variants().iter()) {
      if actual.tag != expected.tag || !push_slices(worklist, actual.payload_types(), expected.payload_types()) {
        return false;
      }
    }
    true
  }

  fn push_macro_syntax<'a>(
    worklist: &mut Vec<(&'a Type, &'a Type)>,
    actual: &'a MacroSyntaxType,
    expected: &'a MacroSyntaxType,
  ) -> bool {
    match (actual, expected) {
      (MacroSyntaxType::Expr(actual), MacroSyntaxType::Expr(expected)) => {
        worklist.push((actual.as_ref(), expected.as_ref()));
        true
      }
      _ => actual == expected,
    }
  }

  let mut worklist = vec![(actual, expected)];
  let mut visited = HashSet::new();
  let mut visits = 0usize;
  while let Some((actual, expected)) = worklist.pop() {
    if !visited.insert((actual as *const Type as usize, expected as *const Type as usize)) {
      continue;
    }
    visits += 1;
    if visits > TYPE_RELATION_NODE_LIMIT {
      return false;
    }

    let matches = match (actual, expected) {
      (Type::List(actual), Type::List(expected))
      | (Type::Set(actual), Type::Set(expected))
      | (Type::Ref(actual, _), Type::Ref(expected, _))
      | (Type::BufList(actual), Type::BufList(expected))
      | (Type::Variadic(actual), Type::Variadic(expected))
      | (Type::Nullable(actual), Type::Nullable(expected)) => {
        worklist.push((actual.as_ref(), expected.as_ref()));
        true
      }
      (Type::Map(actual_key, actual_value), Type::Map(expected_key, expected_value)) => {
        worklist.push((actual_key.as_ref(), expected_key.as_ref()));
        worklist.push((actual_value.as_ref(), expected_value.as_ref()));
        true
      }
      (Type::Tuple(actual), Type::Tuple(expected)) => push_slices(&mut worklist, actual, expected),
      (Type::Struct(actual, actual_args), Type::Struct(expected, expected_args)) => {
        push_struct(&mut worklist, actual, expected) && push_slices(&mut worklist, actual_args, expected_args)
      }
      (Type::Enum(actual, actual_args), Type::Enum(expected, expected_args)) => {
        push_enum(&mut worklist, actual, expected) && push_slices(&mut worklist, actual_args, expected_args)
      }
      (Type::StructDef(actual), Type::StructDef(expected)) => push_struct(&mut worklist, actual, expected),
      (Type::EnumDef(actual), Type::EnumDef(expected)) => push_enum(&mut worklist, actual, expected),
      (Type::TypeRef(actual_name, actual_args), Type::TypeRef(expected_name, expected_args)) => {
        actual_name == expected_name && push_slices(&mut worklist, actual_args, expected_args)
      }
      (Type::Fn(actual), Type::Fn(expected)) => {
        actual.generics == expected.generics
          && actual.where_bounds == expected.where_bounds
          && actual.fn_kind == expected.fn_kind
          && actual.features == expected.features
          && push_slices(&mut worklist, &actual.arg_types, &expected.arg_types)
          && match (&actual.rest_type, &expected.rest_type) {
            (Some(actual), Some(expected)) => {
              worklist.push((actual.as_ref(), expected.as_ref()));
              true
            }
            (None, None) => true,
            _ => false,
          }
          && {
            worklist.push((actual.return_type.as_ref(), expected.return_type.as_ref()));
            true
          }
      }
      (Type::Macro(actual), Type::Macro(expected)) => {
        if actual.generics != expected.generics
          || actual.where_bounds != expected.where_bounds
          || actual.capabilities != expected.capabilities
          || actual.features != expected.features
          || actual.required_inputs.len() != expected.required_inputs.len()
          || actual.optional_inputs.len() != expected.optional_inputs.len()
        {
          false
        } else {
          let required_match = actual
            .required_inputs
            .iter()
            .zip(expected.required_inputs.iter())
            .all(|(actual, expected)| push_macro_syntax(&mut worklist, actual, expected));
          let optional_match = actual
            .optional_inputs
            .iter()
            .zip(expected.optional_inputs.iter())
            .all(|(actual, expected)| push_macro_syntax(&mut worklist, actual, expected));
          let rest_match = match (&actual.rest_input, &expected.rest_input) {
            (Some(actual), Some(expected)) => push_macro_syntax(&mut worklist, actual, expected),
            (None, None) => true,
            _ => false,
          };
          let expansion_match = match (&actual.expansion, &expected.expansion) {
            (MacroExpansionType::Expr(actual), MacroExpansionType::Expr(expected))
            | (MacroExpansionType::Definition(actual), MacroExpansionType::Definition(expected)) => {
              worklist.push((actual.as_ref(), expected.as_ref()));
              true
            }
            (actual, expected) => actual == expected,
          };
          required_match && optional_match && rest_match && expansion_match
        }
      }
      (Type::Syntax(actual), Type::Syntax(expected)) => push_macro_syntax(&mut worklist, actual, expected),
      _ => actual == expected,
    };
    if !matches {
      return false;
    }
  }
  true
}

/// Result of asking whether an annotation is strong enough to authorize
/// static inference or unchecked lowering. Compatibility may still accept a
/// boundary that proof deliberately refuses to cross.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeProof {
  Proven,
  NeedsBoundary(TypeBoundaryReason),
  Mismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeBoundaryReason {
  Dynamic,
  UnknownCallable,
  TagCallable,
  UnresolvedTypeSlot,
  UnboundTypeVariable,
  /// A nullable value flows into a position that does not accept nil, either a
  /// plain type or a nullable of a different origin (Calcit vs JS host). The
  /// proof needs a checked nil elimination at the boundary.
  NullableElimination,
  ErasedTypeArguments,
  RecursiveTypeVariable,
  RecursiveTypeAlias,
  RecursiveTypeSlot,
  UnresolvedNominalIdentity,
  TypeComplexityLimit,
  NumericRefinement,
  SyntaxValue,
}

pub(super) const TYPE_RELATION_NODE_LIMIT: usize = 16_384;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct TypeRelationStats {
  pub(super) node_visits: usize,
  pub(super) memo_hits: usize,
  pub(super) max_worklist: usize,
  pub(super) max_depth: usize,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum PlainRelationMode {
  Compatibility,
  Proof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AliasRelationKey {
  pub(super) alias: Arc<str>,
  pub(super) other: usize,
  pub(super) alias_on_actual_side: bool,
  pub(super) proof: bool,
}

thread_local! {
  pub(super) static TYPE_ALIAS_RELATION_STACK: RefCell<Vec<AliasRelationKey>> = const { RefCell::new(vec![]) };
}

pub(super) struct AliasRelationGuard;

impl Drop for AliasRelationGuard {
  fn drop(&mut self) {
    TYPE_ALIAS_RELATION_STACK.with(|stack| {
      stack.borrow_mut().pop();
    });
  }
}

/// Guard schema-alias expansion within one relation. The key includes relation
/// direction and the other type node, so legitimate repeated aliases in
/// sibling branches remain independent while pure expansion cycles terminate.
pub(super) fn enter_alias_relation(
  alias: &Arc<str>,
  other: &CalcitTypeAnnotation,
  alias_on_actual_side: bool,
  proof: bool,
) -> Result<AliasRelationGuard, TypeBoundaryReason> {
  let key = AliasRelationKey {
    alias: alias.clone(),
    other: other as *const CalcitTypeAnnotation as usize,
    alias_on_actual_side,
    proof,
  };
  TYPE_ALIAS_RELATION_STACK.with(|stack| {
    let mut stack = stack.borrow_mut();
    if stack.contains(&key) {
      return Err(TypeBoundaryReason::RecursiveTypeAlias);
    }
    if stack.len() >= 256 {
      return Err(TypeBoundaryReason::TypeComplexityLimit);
    }
    stack.push(key);
    Ok(AliasRelationGuard)
  })
}

/// Iterative fast path for the high-volume structural part of type relations.
///
/// Returning `None` hands uncommon semantic cases (traits, callable variance,
/// aliases, and generic binding) to the existing matcher. Supported shapes use
/// a per-relation pair memo and a hard node budget, so deep container/nominal
/// arguments and shared DAGs do not consume the Rust call stack.
pub(super) fn bounded_plain_type_relation<'a>(
  actual: &'a CalcitTypeAnnotation,
  expected: &'a CalcitTypeAnnotation,
  mode: PlainRelationMode,
) -> Result<Option<(TypeProof, TypeRelationStats)>, TypeRelationStats> {
  use CalcitTypeAnnotation as Type;
  use TypeBoundaryReason as Boundary;
  use TypeProof::{Mismatch, NeedsBoundary, Proven};

  fn push_pair<'a>(
    worklist: &mut Vec<(&'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation, usize)>,
    left: &'a Arc<CalcitTypeAnnotation>,
    right: &'a Arc<CalcitTypeAnnotation>,
    depth: usize,
  ) {
    worklist.push((left.as_ref(), right.as_ref(), depth + 1));
  }

  fn is_plain_mismatch_node(value: &CalcitTypeAnnotation) -> bool {
    matches!(
      value,
      CalcitTypeAnnotation::Bool
        | CalcitTypeAnnotation::Number
        | CalcitTypeAnnotation::Numeric(_)
        | CalcitTypeAnnotation::String
        | CalcitTypeAnnotation::Symbol
        | CalcitTypeAnnotation::Buffer
        | CalcitTypeAnnotation::CirruQuote
        | CalcitTypeAnnotation::Method
        | CalcitTypeAnnotation::JsObject
        | CalcitTypeAnnotation::FfiResource
        | CalcitTypeAnnotation::Any
        | CalcitTypeAnnotation::Nil
        | CalcitTypeAnnotation::Unit
        | CalcitTypeAnnotation::List(_)
        | CalcitTypeAnnotation::Tuple(_)
        | CalcitTypeAnnotation::Map(_, _)
        | CalcitTypeAnnotation::Set(_)
        | CalcitTypeAnnotation::Ref(_, _)
        | CalcitTypeAnnotation::BufList(_)
        | CalcitTypeAnnotation::Variadic(_)
    )
  }

  fn push_nominal_args<'a>(
    worklist: &mut Vec<(&'a CalcitTypeAnnotation, &'a CalcitTypeAnnotation, usize)>,
    actual_args: &'a [Arc<CalcitTypeAnnotation>],
    expected_args: &'a [Arc<CalcitTypeAnnotation>],
    depth: usize,
    mode: PlainRelationMode,
    bail_on_compat_erased: bool,
    result: &mut TypeProof,
  ) -> Option<bool> {
    if actual_args.is_empty() != expected_args.is_empty() {
      match mode {
        PlainRelationMode::Compatibility if bail_on_compat_erased => return None,
        PlainRelationMode::Compatibility => return Some(true),
        PlainRelationMode::Proof => {
          *result = result.and(NeedsBoundary(Boundary::ErasedTypeArguments));
          return Some(true);
        }
      }
    }
    if actual_args.len() != expected_args.len() {
      return Some(false);
    }
    for (left, right) in actual_args.iter().zip(expected_args.iter()) {
      push_pair(worklist, left, right, depth);
    }
    Some(true)
  }

  let mut worklist = vec![(actual, expected, 0usize)];
  let mut visited: HashSet<(usize, usize)> = HashSet::new();
  let mut result = Proven;
  let mut stats = TypeRelationStats {
    max_worklist: 1,
    ..TypeRelationStats::default()
  };

  while let Some((actual, expected, depth)) = worklist.pop() {
    stats.max_depth = stats.max_depth.max(depth);
    let key = (actual as *const Type as usize, expected as *const Type as usize);
    if !visited.insert(key) {
      stats.memo_hits += 1;
      continue;
    }
    stats.node_visits += 1;
    if stats.node_visits > TYPE_RELATION_NODE_LIMIT {
      return Err(stats);
    }
    if matches!(mode, PlainRelationMode::Compatibility) && !consume_compatibility_relation_visit() {
      return Err(stats);
    }

    match (actual, expected) {
      // No inhabitant satisfies any concrete target, while a TypeVar still needs
      // the binding-aware path so fresh call generics retain `Never` (#2942).
      (Type::Never, expected) if !matches!(expected, Type::TypeVar(_)) => {}
      (Type::TypeVar(left), Type::TypeVar(right)) if left == right => {}
      // Other generic-variable relations need the binding-aware path below,
      // including when their exact inferred value is Dynamic.
      (Type::TypeVar(_), _) | (_, Type::TypeVar(_)) => return Ok(None),
      (_, Type::Never) => return Ok(Some((Mismatch, stats))),
      (_, Type::Dynamic) => {}
      (Type::Dynamic, _) => {
        if matches!(mode, PlainRelationMode::Proof) {
          result = result.and(NeedsBoundary(Boundary::Dynamic));
        }
      }
      // Union membership needs the member list; the full matcher owns it.
      _ if !Type::same_zero_arg_type_ref(actual, expected) && (actual.names_union() || expected.names_union()) => return Ok(None),
      (Type::List(left), Type::List(right))
      | (Type::Set(left), Type::Set(right))
      | (Type::Variadic(left), Type::Variadic(right))
      | (Type::Nullable(left), Type::Nullable(right)) => push_pair(&mut worklist, left, right, depth),
      (Type::Ref(left, _), Type::Ref(right, _)) | (Type::BufList(left), Type::BufList(right)) => {
        push_pair(&mut worklist, left, right, depth);
        if matches!(mode, PlainRelationMode::Proof) {
          worklist.push((right.as_ref(), left.as_ref(), depth + 1));
        }
      }
      (Type::Map(actual_key, actual_value), Type::Map(expected_key, expected_value)) => {
        push_pair(&mut worklist, actual_key, expected_key, depth);
        push_pair(&mut worklist, actual_value, expected_value, depth);
      }
      // Positions are fixed: lengths must agree and each slot relates independently.
      (Type::Tuple(left), Type::Tuple(right)) => {
        if left.len() != right.len() {
          return Ok(Some((Mismatch, stats)));
        }
        for (left, right) in left.iter().zip(right.iter()) {
          push_pair(&mut worklist, left, right, depth);
        }
      }
      // Only a homogeneous tuple is also a `List T`; a heterogeneous one never
      // widens to a List, not even `List Dynamic`. A List never narrows to a
      // tuple either: its length is unproven.
      (Type::Tuple(left), Type::List(right)) => match Type::homogeneous_tuple_item(left) {
        Some(item) => push_pair(&mut worklist, item, right, depth),
        None => return Ok(Some((Mismatch, stats))),
      },
      (Type::TypeRef(actual_name, actual_args), Type::TypeRef(expected_name, expected_args)) => {
        if actual_name != expected_name
          && (actual.expand_single_type_alias().is_some()
            || expected.expand_single_type_alias().is_some()
            || (actual.resolve_schema_alias().is_some_and(|a| {
              !matches!(
                a.as_ref(),
                Type::StructDef(_) | Type::EnumDef(_) | Type::TraitDef(_) | Type::ImplDef(_) | Type::OpenFamily(_)
              )
            }) && expected.resolve_schema_alias().is_some_and(|e| {
              !matches!(
                e.as_ref(),
                Type::StructDef(_) | Type::EnumDef(_) | Type::TraitDef(_) | Type::ImplDef(_) | Type::OpenFamily(_)
              )
            })))
        {
          // Let the guarded alias-aware relation compare the expanded shapes.
          return Ok(None);
        }
        if matches!(mode, PlainRelationMode::Compatibility) && !expected_args.is_empty() && expected.resolve_to_struct().is_some() {
          return Ok(None);
        }
        match Type::type_ref_nominal_match(actual_name, expected_name) {
          Some(true) => {}
          Some(false) => return Ok(Some((Mismatch, stats))),
          None => return Ok(None),
        }
        match push_nominal_args(&mut worklist, actual_args, expected_args, depth, mode, false, &mut result) {
          Some(true) => {}
          Some(false) => return Ok(Some((Mismatch, stats))),
          None => return Ok(None),
        }
      }
      (Type::Struct(actual_def, actual_args), Type::Struct(expected_def, expected_args)) => {
        if matches!(mode, PlainRelationMode::Compatibility) && !expected_args.is_empty() {
          return Ok(None);
        }
        let nominal_match = if Arc::ptr_eq(actual_def, expected_def) {
          Some(true)
        } else {
          Type::struct_nominal_match(actual_def, expected_def)
        };
        match nominal_match {
          Some(true) => {}
          Some(false) => return Ok(Some((Mismatch, stats))),
          None => return Ok(None),
        }
        match push_nominal_args(&mut worklist, actual_args, expected_args, depth, mode, true, &mut result) {
          Some(true) => {}
          Some(false) => return Ok(Some((Mismatch, stats))),
          None => return Ok(None),
        }
      }
      (Type::Enum(actual_def, actual_args), Type::Enum(expected_def, expected_args)) => {
        let nominal_match = if Arc::ptr_eq(actual_def, expected_def) {
          Some(true)
        } else {
          Type::enum_nominal_match(actual_def, expected_def)
        };
        match nominal_match {
          Some(true) => {}
          Some(false) => return Ok(Some((Mismatch, stats))),
          None => return Ok(None),
        }
        match push_nominal_args(&mut worklist, actual_args, expected_args, depth, mode, false, &mut result) {
          Some(true) => {}
          Some(false) => return Ok(Some((Mismatch, stats))),
          None => return Ok(None),
        }
      }
      _ if actual.is_same_scalar_leaf(expected) => {}
      (Type::Numeric(actual), Type::Numeric(expected)) if actual == expected => {}
      (Type::Numeric(_), Type::Number) => {}
      (Type::Number | Type::Numeric(_), Type::Numeric(_)) => {
        if matches!(mode, PlainRelationMode::Proof) {
          result = result.and(NeedsBoundary(Boundary::NumericRefinement));
        } else {
          return Ok(Some((Mismatch, stats)));
        }
      }
      // Introducing nullability preserves the payload evidence. Only
      // elimination requires a checked boundary; containers recurse here too.
      (Type::Nil, Type::Nullable(_)) => {}
      (plain, Type::Nullable(inner)) if !matches!(plain, Type::Nullable(_)) => {
        worklist.push((plain, inner.as_ref(), depth + 1));
      }
      (Type::Nullable(inner), plain) if !matches!(plain, Type::Nullable(_)) => {
        if matches!(mode, PlainRelationMode::Proof) {
          result = result.and(NeedsBoundary(Boundary::NullableElimination));
          worklist.push((inner.as_ref(), plain, depth + 1));
        } else {
          return Ok(Some((Mismatch, stats)));
        }
      }
      (Type::Fn(_), _)
      | (_, Type::Fn(_))
      | (Type::Macro(_), _)
      | (_, Type::Macro(_))
      | (Type::Syntax(_), _)
      | (_, Type::Syntax(_))
      | (Type::Union(_), _)
      | (_, Type::Union(_))
      | (Type::TraitDef(_), _)
      | (_, Type::TraitDef(_))
      | (Type::ImplDef(_), _)
      | (_, Type::ImplDef(_))
      | (Type::OpenFamily(_), _)
      | (_, Type::OpenFamily(_))
      | (Type::DynTrait(_), _)
      | (_, Type::DynTrait(_))
      | (Type::TraitSet(_), _)
      | (_, Type::TraitSet(_))
      | (Type::TypeSlot(_), _)
      | (_, Type::TypeSlot(_))
      | (Type::StructDef(_), _)
      | (_, Type::StructDef(_))
      | (Type::EnumDef(_), _)
      | (_, Type::EnumDef(_))
      | (Type::TypeRef(_, _), _)
      | (_, Type::TypeRef(_, _)) => return Ok(None),
      _ if is_plain_mismatch_node(actual) && is_plain_mismatch_node(expected) => return Ok(Some((Mismatch, stats))),
      _ => return Ok(None),
    }
    stats.max_worklist = stats.max_worklist.max(worklist.len());
  }

  Ok(Some((result, stats)))
}

pub(super) fn render_bounded_type_list(
  types: &[Arc<CalcitTypeAnnotation>],
  depth: usize,
  remaining: &mut usize,
  render: fn(&CalcitTypeAnnotation, usize, &mut usize) -> String,
) -> String {
  let mut parts = vec![];
  for annotation in types {
    if *remaining == 0 {
      parts.push("…".to_owned());
      break;
    }
    parts.push(render(annotation.as_ref(), depth, remaining));
  }
  parts.join(", ")
}

impl TypeProof {
  pub fn is_proven(self) -> bool {
    matches!(self, Self::Proven)
  }

  pub fn is_mismatch(self) -> bool {
    matches!(self, Self::Mismatch)
  }

  pub(super) fn and(self, other: Self) -> Self {
    match (self, other) {
      (Self::Mismatch, _) | (_, Self::Mismatch) => Self::Mismatch,
      (Self::NeedsBoundary(reason), _) | (_, Self::NeedsBoundary(reason)) => Self::NeedsBoundary(reason),
      (Self::Proven, Self::Proven) => Self::Proven,
    }
  }
}

/// Policy flags for [`join_open_peer_supertype`].
#[derive(Clone, Copy, Default)]
pub(crate) struct OpenPeerJoinOptions {
  pub(crate) join_numeric_to_number: bool,
  pub(crate) join_distinct_structs: bool,
  pub(crate) join_trait_sets: bool,
}

/// Shared open-peer supertype lattice join used by Typed IR elaboration and CoreLint.
pub(crate) fn join_open_peer_supertype(
  left: &Arc<CalcitTypeAnnotation>,
  right: &Arc<CalcitTypeAnnotation>,
  opts: OpenPeerJoinOptions,
  is_struct: impl Fn(&CalcitTypeAnnotation) -> bool,
  is_anon_enum: impl Fn(&CalcitTypeAnnotation) -> bool,
  is_fn: impl Fn(&CalcitTypeAnnotation) -> bool,
) -> Option<Arc<CalcitTypeAnnotation>> {
  use CalcitTypeAnnotation as Ty;
  if opts.join_numeric_to_number
    && matches!(left.as_ref(), Ty::Number | Ty::Numeric(_))
    && matches!(right.as_ref(), Ty::Number | Ty::Numeric(_))
  {
    return Some(Arc::new(Ty::Number));
  }
  let (l_open_s, r_open_s) = (left.is_any_struct_family(), right.is_any_struct_family());
  if (l_open_s && (r_open_s || is_struct(right)))
    || (r_open_s && is_struct(left))
    || (opts.join_distinct_structs && is_struct(left) && is_struct(right))
  {
    return Some(Arc::new(Ty::OpenFamily(OpenTypeFamily::Struct)));
  }
  if is_anon_enum(left) && is_anon_enum(right) {
    return Some(Ty::anonymous_enum_type());
  }
  let (l_open_f, r_open_f) = (left.is_any_fn_family(), right.is_any_fn_family());
  if (l_open_f && (r_open_f || is_fn(right))) || (r_open_f && is_fn(left)) {
    return Some(Arc::new(Ty::DynFn));
  }
  if opts.join_trait_sets && matches!(left.as_ref(), Ty::TraitSet(_)) && matches!(right.as_ref(), Ty::TraitSet(_)) {
    return Some(Arc::new(Ty::OpenFamily(OpenTypeFamily::TraitDef)));
  }
  match (left.as_ref(), right.as_ref()) {
    (Ty::EnumDef(_), Ty::EnumDef(_)) => Some(Arc::new(Ty::OpenFamily(OpenTypeFamily::EnumDef))),
    (Ty::StructDef(_), Ty::StructDef(_)) => Some(Arc::new(Ty::OpenFamily(OpenTypeFamily::StructDef))),
    (Ty::Nil, _) if !right.contains_dynamic() => Some(Ty::lift_with_nil(right)),
    (_, Ty::Nil) if !left.contains_dynamic() => Some(Ty::lift_with_nil(left)),
    _ => None,
  }
}

/// Qualify declaration-owned type references in `owner_ns` when present and
/// substitute nominal generic `bindings`.
pub(crate) fn instantiate_nominal_member_type(
  owner_ns: Option<&str>,
  raw_tmpl: &Arc<CalcitTypeAnnotation>,
  bindings: &TypeBindings,
  qualify: impl FnOnce(&Arc<CalcitTypeAnnotation>, &str) -> Arc<CalcitTypeAnnotation>,
) -> Arc<CalcitTypeAnnotation> {
  let qualified = match owner_ns.filter(|ns| !ns.is_empty()) {
    Some(ns) => qualify(raw_tmpl, ns),
    None => raw_tmpl.clone(),
  };
  CalcitTypeAnnotation::subst_type_vars_opt(&qualified, bindings)
}

/// Materialize applied generic arguments from `bindings`, defaulting unbound
/// slots to `Dynamic` when `fallback_dynamic` matches or `Never` otherwise.
pub(crate) fn finalize_nominal_generic_args(
  generics: &[Arc<str>],
  bindings: &TypeBindings,
  fallback_dynamic: impl Fn(&Arc<str>, &str) -> bool,
) -> Vec<Arc<CalcitTypeAnnotation>> {
  generics
    .iter()
    .map(|g| {
      bindings.get(g).cloned().unwrap_or_else(|| {
        let bare = source_type_variable(g).trim_start_matches('\'');
        if fallback_dynamic(g, bare) {
          crate::calcit::DYNAMIC_TYPE.clone()
        } else {
          Arc::new(CalcitTypeAnnotation::Never)
        }
      })
    })
    .collect()
}
