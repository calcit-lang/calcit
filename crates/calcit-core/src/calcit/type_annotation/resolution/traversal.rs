use super::super::*;

impl CalcitTypeAnnotation {
  /// Invoke `visit` on every immediate child type annotation in traversal order.
  fn for_each_child<'a>(&'a self, visit: &mut impl FnMut(&'a Self)) {
    match self {
      Self::TypeRef(_, args) | Self::Struct(_, args) | Self::Enum(_, args) | Self::Tuple(args) => {
        args.iter().for_each(|arg| visit(arg));
      }
      Self::List(inner)
      | Self::Set(inner)
      | Self::Ref(inner, _)
      | Self::BufList(inner)
      | Self::Nullable(inner)
      | Self::JsPromise(inner)
      | Self::Variadic(inner) => {
        visit(inner);
      }
      Self::AssocType(base, _, args) => {
        visit(base);
        args.iter().for_each(|arg| visit(arg));
      }
      Self::Map(key, value) => {
        visit(key);
        visit(value);
      }
      Self::Fn(signature) => {
        let mut visit_fn = |sig: &'a CalcitFnTypeAnnotation| {
          sig.arg_types.iter().for_each(|arg| visit(arg));
          if let Some(rest) = &sig.rest_type {
            visit(rest);
          }
          visit(&sig.return_type);
          if let Some(guard) = &sig.guard {
            visit(guard);
          }
        };
        visit_fn(signature);
        for case in signature.cases.iter() {
          visit_fn(case);
        }
      }
      _ => {}
    }
  }

  /// Check whether any nested component (including `self`) satisfies `predicate`.
  pub(crate) fn any_component(&self, predicate: impl Fn(&Self) -> bool) -> bool {
    let mut pending = vec![self];
    while let Some(annotation) = pending.pop() {
      if predicate(annotation) {
        return true;
      }
      annotation.for_each_child(&mut |child| pending.push(child));
    }
    false
  }

  /// Visit components top-down; `visit` returns whether to descend into one.
  /// Children are the same as for `any_component`.
  pub(crate) fn walk_components(&self, visit: &mut impl FnMut(&Self) -> bool) {
    if !visit(self) {
      return;
    }
    self.for_each_child(&mut |child| child.walk_components(visit));
  }

  /// Check whether this annotation contains any `TypeVar`.
  pub fn contains_type_var(&self) -> bool {
    self.any_component(|annotation| matches!(annotation, Self::TypeVar(_)))
  }

  /// Check whether this annotation contains `Never`, e.g. the payload slot
  /// inferred from a payload-free constructor such as `Option :none`.
  pub(crate) fn contains_never(&self) -> bool {
    self.any_component(|annotation| matches!(annotation, Self::Never))
  }

  /// Refine payload-free inference only to a proven closed supertype. The
  /// ordinary relation still controls variance, nominal identity and Ref
  /// invariance; caller-owned variables cannot be inferred in reverse.
  pub(in super::super) fn can_refine_bottom_binding(&self, actual: &Self) -> bool {
    self.contains_never() && !self.contains_type_var() && !actual.contains_type_var() && self.is_proven_for(actual)
  }

  /// Prove `self <: expected` treating all `TypeVar`s as rigid (never
  /// speculatively binding an unbound variable in a temporary map).
  pub(in super::super) fn is_rigidly_proven_for(&self, expected: &Self) -> bool {
    CallTypeProof::default().prove(self, expected).is_proven()
  }

  /// Least upper bound of two types when refining `Never` (bottom) slots
  /// componentwise in covariant positions (for example, `Result<Never, String>`
  /// and `Result<Number, Never>` join to `Result<Number, String>`, and
  /// `Map<Never, Number>` and `Map<Tag, Never>` join to `Map<Tag, Number>`).
  ///
  /// Returns `None` when neither type contains `Never` or when any non-`Never`
  /// position is incompatible (or invariant, such as `Ref`). Never invents
  /// `Dynamic`.
  pub(crate) fn join_never_types(left: &Self, right: &Self) -> Option<Arc<Self>> {
    if !left.contains_never() && !right.contains_never() {
      return None;
    }
    let joined = Self::join_never_inner(left, right)?;
    if joined.as_ref() == left && joined.as_ref() == right {
      return None;
    }
    Some(joined)
  }

  fn join_never_inner(left: &Self, right: &Self) -> Option<Arc<Self>> {
    if matches!(left, Self::Never) {
      return Some(Arc::new(right.clone()));
    }
    if matches!(right, Self::Never) {
      return Some(Arc::new(left.clone()));
    }
    if left == right {
      return Some(Arc::new(left.clone()));
    }
    if !left.contains_never() && !right.contains_never() {
      if !right.mentions_dynamic() && left.is_rigidly_proven_for(right) {
        return Some(Arc::new(right.clone()));
      }
      if !left.mentions_dynamic() && right.is_rigidly_proven_for(left) {
        return Some(Arc::new(left.clone()));
      }
      return None;
    }
    struct JoinNeverCtx;
    impl StructuralJoinContext for JoinNeverCtx {
      fn join_child(
        &self,
        _expected: Option<&Arc<CalcitTypeAnnotation>>,
        left: &Arc<CalcitTypeAnnotation>,
        right: &Arc<CalcitTypeAnnotation>,
      ) -> Option<Arc<CalcitTypeAnnotation>> {
        CalcitTypeAnnotation::join_never_inner(left, right)
      }
      fn join_nominal(
        &self,
        _expected: Option<&Arc<CalcitTypeAnnotation>>,
        left: &Arc<CalcitTypeAnnotation>,
        right: &Arc<CalcitTypeAnnotation>,
      ) -> StructuralJoinOutcome {
        if matches!(
          (left.as_ref(), right.as_ref()),
          (CalcitTypeAnnotation::TypeRef(_, _), CalcitTypeAnnotation::TypeRef(_, _))
        ) {
          return StructuralJoinOutcome::NotApplicable;
        }
        let join_one = |_: Option<&Arc<CalcitTypeAnnotation>>, x: &Arc<CalcitTypeAnnotation>, y: &Arc<CalcitTypeAnnotation>| {
          CalcitTypeAnnotation::join_never_inner(x, y)
        };
        match join_nominal_family(
          None,
          left,
          right,
          |t| match t.as_ref() {
            CalcitTypeAnnotation::Enum(e, a) => Some((e.clone(), a.clone())),
            CalcitTypeAnnotation::TypeRef(_, a) => t.resolve_to_enum().map(|e| (Arc::new(e), a.clone())),
            _ => None,
          },
          |e1, e2| e1 == e2 || e1.same_nominal_definition(e2) || e1.shares_local_definition_storage(e2),
          CalcitTypeAnnotation::Enum,
          join_one,
        ) {
          StructuralJoinOutcome::NotApplicable => join_nominal_family(
            None,
            left,
            right,
            |t| match t.as_ref() {
              CalcitTypeAnnotation::Struct(s, a) => Some((s.clone(), a.clone())),
              CalcitTypeAnnotation::TypeRef(_, a) => t.resolve_to_struct().map(|s| (Arc::new(s), a.clone())),
              _ => None,
            },
            |s1, s2| s1 == s2 || s1.same_nominal_definition(s2) || s1.shares_local_definition_storage(s2),
            CalcitTypeAnnotation::Struct,
            join_one,
          ),
          outcome => outcome,
        }
      }
      fn match_type_ref_names(
        &self,
        _left: &Arc<CalcitTypeAnnotation>,
        n1: &str,
        _right: &Arc<CalcitTypeAnnotation>,
        n2: &str,
      ) -> bool {
        CalcitTypeAnnotation::type_ref_name_matches(n1, n2)
      }
    }
    match join_structural_with(&JoinNeverCtx, None, &Arc::new(left.clone()), &Arc::new(right.clone())) {
      StructuralJoinOutcome::Joined(ty) => Some(ty),
      StructuralJoinOutcome::Incompatible => None,
      StructuralJoinOutcome::NotApplicable => {
        if !right.mentions_dynamic() && left.is_rigidly_proven_for(right) {
          Some(Arc::new(right.clone()))
        } else if !left.mentions_dynamic() && right.is_rigidly_proven_for(left) {
          Some(Arc::new(left.clone()))
        } else {
          None
        }
      }
    }
  }

  /// Check whether this annotation recursively contains one named `TypeVar`.
  ///
  /// Generic matching uses this as an occurs-check before recording a binding,
  /// so a value such as `Optional<T>` cannot bind `T` to a type containing
  /// itself and make later comparisons recurse forever.
  pub(crate) fn contains_type_var_named(&self, name: &str) -> bool {
    self.any_component(|annotation| matches!(annotation, Self::TypeVar(current) if current.as_ref() == name))
  }

  /// Binding-aware occurs-check used before inserting a generic binding.
  ///
  /// Following existing aliases is necessary to reject indirect cycles such
  /// as `T = U` followed by `U = Optional<T>`. `visiting` also keeps this
  /// defensive check finite if it receives an already-cyclic binding graph.
  pub(in super::super) fn contains_type_var_named_with_bindings(&self, name: &str, bindings: &TypeBindings) -> bool {
    if self.contains_type_var_named(name) {
      return true;
    }

    fn walk(annotation: &CalcitTypeAnnotation, name: &str, bindings: &TypeBindings, visiting: &mut HashSet<Arc<str>>) -> bool {
      match annotation {
        CalcitTypeAnnotation::TypeVar(current) => {
          if current.as_ref() == name {
            return true;
          }
          if !visiting.insert(current.clone()) {
            return false;
          }
          let found = bindings
            .get(current)
            .is_some_and(|bound| walk(bound.as_ref(), name, bindings, visiting));
          visiting.remove(current);
          found
        }
        CalcitTypeAnnotation::TypeRef(_, args)
        | CalcitTypeAnnotation::Struct(_, args)
        | CalcitTypeAnnotation::Enum(_, args)
        | CalcitTypeAnnotation::Tuple(args) => args.iter().any(|arg| walk(arg, name, bindings, visiting)),
        CalcitTypeAnnotation::List(inner)
        | CalcitTypeAnnotation::Set(inner)
        | CalcitTypeAnnotation::Ref(inner, _)
        | CalcitTypeAnnotation::BufList(inner)
        | CalcitTypeAnnotation::Nullable(inner)
        | CalcitTypeAnnotation::JsPromise(inner)
        | CalcitTypeAnnotation::Variadic(inner) => walk(inner, name, bindings, visiting),
        CalcitTypeAnnotation::Map(key, value) => walk(key, name, bindings, visiting) || walk(value, name, bindings, visiting),
        CalcitTypeAnnotation::Fn(signature) => {
          signature.arg_types.iter().any(|arg| walk(arg, name, bindings, visiting))
            || walk(&signature.return_type, name, bindings, visiting)
            || signature.guard.as_ref().is_some_and(|guard| walk(guard, name, bindings, visiting))
            || signature
              .rest_type
              .as_ref()
              .is_some_and(|rest| walk(rest, name, bindings, visiting))
            || signature
              .cases
              .iter()
              .any(|case| walk(&CalcitTypeAnnotation::Fn(case.clone()), name, bindings, visiting))
        }
        _ => false,
      }
    }

    walk(self, name, bindings, &mut HashSet::new())
  }
}
