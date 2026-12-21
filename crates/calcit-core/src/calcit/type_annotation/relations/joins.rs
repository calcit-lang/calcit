use super::super::*;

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
    (CalcitTypeAnnotation::JsPromise(a), CalcitTypeAnnotation::JsPromise(b), None) => {
      wrap(ctx.join_child(None, a, b).map(CalcitTypeAnnotation::JsPromise))
    }
    (CalcitTypeAnnotation::JsPromise(a), CalcitTypeAnnotation::JsPromise(b), Some(CalcitTypeAnnotation::JsPromise(e))) => {
      wrap(ctx.join_child(Some(e), a, b).map(CalcitTypeAnnotation::JsPromise))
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
