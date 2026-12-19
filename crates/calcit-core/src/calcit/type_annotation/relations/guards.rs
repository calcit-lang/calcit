use super::super::*;

pub(in super::super) const TYPE_DIAGNOSTIC_DEPTH_LIMIT: usize = 32;
pub(in super::super) const TYPE_RELATION_NODE_LIMIT: usize = 16_384;

pub(in super::super) struct CompatibilityRelationGuard {
  pub(in super::super) owns_context: bool,
}

impl Drop for CompatibilityRelationGuard {
  fn drop(&mut self) {
    if self.owns_context {
      COMPATIBILITY_RELATION_VISITS.with(|visits| visits.set(None));
    }
  }
}

pub(in super::super) fn enter_compatibility_relation() -> CompatibilityRelationGuard {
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

pub(in super::super) fn consume_compatibility_relation_visit() -> bool {
  COMPATIBILITY_RELATION_VISITS.with(|visits| {
    let next = visits.get().unwrap_or(0).saturating_add(1);
    visits.set(Some(next));
    next <= TYPE_RELATION_NODE_LIMIT
  })
}

pub(in super::super) fn with_type_relation_symbol<T>(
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
pub(in super::super) type UnionRelationKey = (Arc<str>, Arc<str>, bool);

pub(in super::super) struct UnionRelationAssumption {
  pub(in super::super) key: UnionRelationKey,
}

impl Drop for UnionRelationAssumption {
  fn drop(&mut self) {
    UNION_RELATION_ASSUMPTIONS.with(|active| {
      active.borrow_mut().remove(&self.key);
    });
  }
}

pub(in super::super) fn union_relation_identity(union_def: &CalcitUnionDef) -> Arc<str> {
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
pub(in super::super) fn enter_union_relation_assumption(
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

pub(in super::super) type UnionTraitKey = (Arc<str>, Option<u64>, Option<Arc<str>>, Arc<str>);

pub(in super::super) struct UnionTraitAssumption {
  pub(in super::super) key: UnionTraitKey,
}

impl Drop for UnionTraitAssumption {
  fn drop(&mut self) {
    UNION_TRAIT_ASSUMPTIONS.with(|active| {
      active.borrow_mut().remove(&self.key);
    });
  }
}

pub(in super::super) fn enter_union_trait_assumption(
  union_def: &CalcitUnionDef,
  expected_trait: &CalcitTrait,
) -> Option<UnionTraitAssumption> {
  let key = (
    union_relation_identity(union_def),
    expected_trait.runtime_id,
    expected_trait.definition_ref.clone(),
    Arc::from(expected_trait.name.ref_str()),
  );
  let entered = UNION_TRAIT_ASSUMPTIONS.with(|active| active.borrow_mut().insert(key.clone()));
  entered.then(|| UnionTraitAssumption { key })
}

pub(in super::super) fn type_ref_arity_resolution_key(name: &str) -> Arc<str> {
  let stripped = name.trim_start_matches('\'').trim_start_matches(':');
  if stripped.contains('/') {
    Arc::from(stripped)
  } else if let Some(namespace) = current_type_annotation_namespace() {
    Arc::from(format!("{namespace}/{stripped}"))
  } else {
    Arc::from(stripped)
  }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in super::super) struct AliasRelationKey {
  pub(in super::super) alias: Arc<str>,
  pub(in super::super) other: usize,
  pub(in super::super) alias_on_actual_side: bool,
  pub(in super::super) proof: bool,
}

thread_local! {
  pub(in super::super) static TYPE_ALIAS_RELATION_STACK: RefCell<Vec<AliasRelationKey>> = const { RefCell::new(vec![]) };
}

pub(in super::super) struct AliasRelationGuard;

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
pub(in super::super) fn enter_alias_relation(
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

pub(in super::super) fn render_bounded_type_list(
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
