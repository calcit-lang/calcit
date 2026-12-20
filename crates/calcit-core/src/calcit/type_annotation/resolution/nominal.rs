use super::super::*;

impl CalcitTypeAnnotation {
  /// Try to resolve this type annotation to a concrete `CalcitStructDef` definition.
  /// Works for `Struct(def, _)` and `TypeRef("ns/name", _)` that can be
  /// looked up from the program registry.
  pub fn resolve_to_struct(&self) -> Option<CalcitStructDef> {
    self.resolve_to_struct_with_ref().map(|(s, _)| s)
  }

  /// Resolve to struct, also returning the (ns, def) path when available from a TypeRef.
  /// The path can be used to construct an Import reference for JS codegen compatibility.
  #[allow(clippy::type_complexity)]
  pub fn resolve_to_struct_with_ref(&self) -> Option<(CalcitStructDef, Option<(Arc<str>, Arc<str>)>)> {
    match self {
      Self::Struct(base, _) => Some((base.as_ref().clone(), split_nominal_definition_ref(base.definition_ref.as_deref()))),
      Self::TypeRef(name, _) => {
        // TypeRef name may be "ns/def" or just "def" — try to split on '/'
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some((ns, def)) = stripped.rsplit_once('/') {
          resolve_struct_from_program(ns, def).map(|s| (s, Some((Arc::from(ns), Arc::from(def)))))
        } else {
          current_type_annotation_namespace()
            .and_then(|ns| resolve_struct_from_program(&ns, stripped).map(|s| (s, Some((ns, Arc::from(stripped))))))
            .or_else(|| resolve_struct_from_program(CORE_NS, stripped).map(|s| (s, Some((Arc::from(CORE_NS), Arc::from(stripped))))))
        }
      }
      Self::TypeSlot(name) => resolve_type_slot(name).and_then(|bound| bound.resolve_to_struct_with_ref()),
      _ => None,
    }
  }

  /// Try to resolve this type annotation to a concrete `CalcitEnumDef` definition.
  /// Works for `Enum(def, _)` and `TypeRef("ns/name", _)` that can be
  /// looked up from the program registry.
  pub fn resolve_to_enum(&self) -> Option<CalcitEnumDef> {
    self.resolve_to_enum_with_ref().map(|(e, _)| e)
  }

  /// Resolve to enum, also returning the (ns, def) path when available from a TypeRef.
  /// The path can be used to construct an Import reference for JS codegen compatibility.
  #[allow(clippy::type_complexity)]
  pub fn resolve_to_enum_with_ref(&self) -> Option<(CalcitEnumDef, Option<(Arc<str>, Arc<str>)>)> {
    match self {
      Self::Enum(base, _) => Some((
        base.as_ref().clone(),
        split_nominal_definition_ref(base.definition_ref().map(AsRef::as_ref)),
      )),
      Self::TypeRef(name, _) => {
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some((ns, def)) = stripped.rsplit_once('/') {
          resolve_enum_from_program(ns, def).map(|e| (e, Some((Arc::from(ns), Arc::from(def)))))
        } else {
          current_type_annotation_namespace()
            .and_then(|ns| resolve_enum_from_program(&ns, stripped).map(|e| (e, Some((ns, Arc::from(stripped))))))
            .or_else(|| {
              // Core named types are commonly written without a namespace in
              // schemas because calcit.core is implicitly available.
              resolve_enum_from_program(CORE_NS, stripped).map(|e| (e, Some((Arc::from(CORE_NS), Arc::from(stripped)))))
            })
        }
      }
      Self::TypeSlot(name) => resolve_type_slot(name).and_then(|bound| bound.resolve_to_enum_with_ref()),
      _ => None,
    }
  }

  /// Resolve this type annotation to a source-backed `CalcitTrait` definition and its `(ns, def)` path.
  #[allow(clippy::type_complexity)]
  pub fn resolve_to_source_trait_with_ref(&self) -> Option<(Arc<CalcitTrait>, (Arc<str>, Arc<str>))> {
    let resolve_ns_def = |ns: &str, def: &str| {
      let resolved = crate::runner::preprocess::resolve_source_trait_instance_type(ns, def)?;
      resolved
        .single_trait()
        .map(|trait_def| (trait_def.clone(), (Arc::from(ns), Arc::from(def))))
    };
    match self {
      Self::TraitSet(traits) if traits.len() == 1 => {
        let trait_def = &traits[0];
        let (ns, def) = split_nominal_definition_ref(trait_def.definition_ref.as_deref())?;
        Some((trait_def.clone(), (ns, def)))
      }
      Self::TypeRef(name, args) if args.is_empty() => {
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some((ns, def)) = stripped.rsplit_once('/') {
          resolve_ns_def(ns, def)
        } else {
          current_type_annotation_namespace()
            .and_then(|ns| resolve_ns_def(&ns, stripped))
            .or_else(|| resolve_ns_def(CORE_NS, stripped))
        }
      }
      Self::TypeSlot(name) => resolve_type_slot(name).and_then(|bound| bound.resolve_to_source_trait_with_ref()),
      _ => None,
    }
  }

  /// Resolve this type annotation to a declared external-object host trait (`defexternal` or `deftrait` with `:ffi {:kind :external-object}`).
  #[allow(clippy::type_complexity)]
  pub fn resolve_to_external_object_trait_with_ref(&self) -> Option<(Arc<CalcitTrait>, (Arc<str>, Arc<str>))> {
    let (trait_def, (ns, def)) = self.resolve_to_source_trait_with_ref()?;
    let ffi = crate::program::lookup_def_ffi(&ns, &def)?;
    crate::snapshot::ffi_metadata_is_external_object(&ffi).then_some((trait_def, (ns, def)))
  }

  /// Whether this is a zero-argument reference naming a `defunion`.
  pub(crate) fn names_union(&self) -> bool {
    matches!(self, Self::TypeRef(_, args) if args.is_empty()) && self.resolve_to_union().is_some()
  }

  pub(in super::super) fn same_zero_arg_type_ref(left: &Self, right: &Self) -> bool {
    matches!((left, right), (Self::TypeRef(a, a_args), Self::TypeRef(b, b_args))
      if a_args.is_empty() && b_args.is_empty() && a.trim_start_matches('\'') == b.trim_start_matches('\''))
  }

  /// Relation rules for `defunion` types, or `None` when neither side is a union.
  ///
  /// A member type flows into its union, and a union flows into a union that
  /// has all of its members. A union also flows into a nullable destination
  /// of a type it flows into (`JsNullish<U>`). It flows nowhere else except
  /// Dynamic and unconstrained type variables: its value must be taken apart
  /// with `match`.
  #[inline]
  pub(in super::super) fn union_relation(
    &self,
    expected: &Self,
    bindings: &mut TypeBindings,
    mode: PlainRelationMode,
  ) -> Option<TypeProof> {
    // Cheap shape check first: only zero-argument references can name a union.
    // The full check lives out of line so relation recursion keeps small frames.
    let zero_arg_ref = |annotation: &Self| matches!(annotation, Self::TypeRef(_, args) if args.is_empty());
    if !zero_arg_ref(self) && !zero_arg_ref(expected) {
      return None;
    }
    self.union_relation_slow(expected, bindings, mode)
  }

  #[inline(never)]
  pub(in super::super) fn union_relation_slow(
    &self,
    expected: &Self,
    bindings: &mut TypeBindings,
    mode: PlainRelationMode,
  ) -> Option<TypeProof> {
    use TypeProof::{Mismatch, NeedsBoundary, Proven};
    let as_union = |annotation: &Self| match annotation {
      Self::TypeRef(_, args) if args.is_empty() => annotation.resolve_to_union(),
      _ => None,
    };
    let expected_union = as_union(expected);
    let actual_union = as_union(self);
    if expected_union.is_none() && actual_union.is_none() {
      return None;
    }
    match (self, expected) {
      (Self::Never, _) => return Some(Proven),
      (_, Self::Dynamic) => return Some(Proven),
      (Self::Dynamic, _) => {
        return Some(match mode {
          PlainRelationMode::Proof => NeedsBoundary(TypeBoundaryReason::Dynamic),
          PlainRelationMode::Compatibility => Proven,
        });
      }
      (Self::TypeVar(_), _) | (_, Self::TypeVar(_)) => return None,
      (_, Self::TypeSlot(_)) => return None,
      // An actual slot relates as its bound type, so a slot bound to this union
      // relates as the union itself (#2642) and one bound to a member as that
      // member. A recursive binding defers to the slot's own relation arm.
      (Self::TypeSlot(name), _) => {
        let bound = resolve_type_slot(name)?;
        return with_type_relation_symbol(&TYPE_RELATION_SLOT_STACK, name, || match mode {
          PlainRelationMode::Proof => bound.prove_with_bindings(expected, bindings),
          PlainRelationMode::Compatibility => {
            if bound.compatible_with_bindings(expected, bindings) {
              Proven
            } else {
              Mismatch
            }
          }
        });
      }
      _ => {}
    }
    let relate = |actual: &Self, expected: &Self, bindings: &mut TypeBindings| match mode {
      PlainRelationMode::Proof => actual.prove_with_bindings(expected, bindings),
      PlainRelationMode::Compatibility => {
        if actual.compatible_with_bindings(expected, bindings) {
          Proven
        } else {
          Mismatch
        }
      }
    };
    // Relate one actual type to a union: the first member that admits it wins.
    let into_union = |actual: &Self, union_def: &CalcitUnionDef, bindings: &mut TypeBindings| {
      let Ok(members) = union_def.checked_members() else {
        return Mismatch;
      };
      let mut best = Mismatch;
      for member in members {
        match relate(actual, member.annotation.as_ref(), bindings) {
          Proven => return Proven,
          boundary @ NeedsBoundary(_) if best.is_mismatch() => best = boundary,
          _ => {}
        }
      }
      best
    };
    Some(match (actual_union, expected_union) {
      (Some(actual), Some(expected)) if actual.same_definition(&expected) => Proven,
      (Some(actual), Some(expected)) => {
        let Ok(members) = actual.checked_members() else {
          return Some(Mismatch);
        };
        // Recursive unions come back to this same pair through their members.
        // Assume the pair holds while it is being checked, so the cycle closes
        // here instead of overflowing the stack (#2687).
        let Some(_assumption) = enter_union_relation_assumption(&actual, &expected, mode) else {
          return Some(Proven);
        };
        let mut result = Proven;
        for member in members {
          result = result.and(into_union(member.annotation.as_ref(), &expected, bindings));
          if result.is_mismatch() {
            break;
          }
        }
        result
      }
      // A union value is a value of its own type, so it lifts into a nullable
      // destination of that type like any other `T` into `JsNullish<T>`.
      (Some(_), None) => match expected {
        Self::Nullable(inner) => relate(self, inner.as_ref(), bindings),
        // Trait bounds are satisfied when every closed union member satisfies the bound.
        Self::TraitSet(_) => return None,
        _ => Mismatch,
      },
      (None, Some(expected)) => into_union(self, &expected, bindings),
      (None, None) => unreachable!("checked above"),
    })
  }

  /// Resolve a named reference to a `defunion` definition.
  pub fn resolve_to_union(&self) -> Option<Arc<CalcitUnionDef>> {
    match self {
      Self::TypeRef(name, args) if args.is_empty() => {
        let stripped = name.trim_start_matches('\'').trim_start_matches(':');
        if let Some((ns, def)) = stripped.rsplit_once('/') {
          resolve_union_from_program(ns, def)
        } else {
          current_type_annotation_namespace()
            .and_then(|ns| resolve_union_from_program(&ns, stripped))
            .or_else(|| resolve_union_from_program(CORE_NS, stripped))
        }
      }
      Self::TypeSlot(name) => resolve_type_slot(name).and_then(|bound| bound.resolve_to_union()),
      _ => None,
    }
  }

  /// Whether this type resolves directly or through `deftype`/non-constructor aliases to a closed union.
  pub(in super::super) fn expands_to_union(&self) -> bool {
    self.resolve_to_union().is_some()
      || (matches!(self, Self::TypeRef(_, _) | Self::TypeSlot(_))
        && Self::expand_value_type_aliases(&Arc::new(self.clone()))
          .resolve_to_union()
          .is_some())
  }
}
