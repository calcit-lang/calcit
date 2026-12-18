//! Type-predicate narrowing and static predicate truth analysis for control flow.

use super::*;

fn is_core_equality(head: Option<&Calcit>) -> bool {
  match head {
    Some(Calcit::Proc(CalcitProc::NativeEquals)) => true,
    Some(Calcit::Import(CalcitImport { ns, def, .. })) => {
      ns.as_ref() == calcit::CORE_NS && def.as_ref() == "=" && program::has_bundled_core_source()
    }
    _ => false,
  }
}

fn local_or_symbol_name(value: &Calcit) -> Option<Arc<str>> {
  match value {
    Calcit::Local(local) => Some(local.sym.clone()),
    Calcit::Symbol { sym, .. } => Some(sym.clone()),
    _ => None,
  }
}

fn core_predicate_name(head: Option<&Calcit>) -> Option<&str> {
  match head {
    Some(Calcit::Import(CalcitImport { ns, def, .. })) if ns.as_ref() == calcit::CORE_NS && program::has_bundled_core_source() => {
      Some(def.as_ref())
    }
    Some(Calcit::Proc(proc)) => Some(proc.as_ref()),
    _ => None,
  }
}

fn syntax_list_annotation() -> Arc<CalcitTypeAnnotation> {
  Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(
    MacroSyntaxType::Syntax,
  )))))
}

fn unwrap_nullable_binding(sym: &Arc<str>, scope_types: &ScopeTypes) -> Option<(Arc<str>, Arc<CalcitTypeAnnotation>)> {
  scope_types.get(sym).and_then(|current| {
    if let CalcitTypeAnnotation::Nullable(inner) = current.as_ref() {
      Some((sym.clone(), inner.clone()))
    } else {
      None
    }
  })
}

fn predicate_target_kind(pred_name: &str) -> Option<&'static str> {
  CalcitTypeAnnotation::predicate_target_kind(pred_name)
}

fn static_runtime_type_kind(ty: &CalcitTypeAnnotation) -> Option<&'static str> {
  if let Some(kind) = ty.runtime_type_kind() {
    return Some(kind);
  }
  match ty {
    CalcitTypeAnnotation::TypeRef(_, _) => {
      let expanded = CalcitTypeAnnotation::expand_schema_alias(&Arc::new(ty.clone()));
      if expanded.as_ref() != ty {
        static_runtime_type_kind(expanded.as_ref())
      } else if ty.resolve_to_struct().is_some() {
        Some("struct")
      } else if ty.resolve_to_enum().is_some() {
        Some("enum")
      } else if ty.resolve_to_fn().is_some() {
        Some("fn")
      } else {
        None
      }
    }
    _ => None,
  }
}

fn static_type_predicate_matches_kind(ty: &CalcitTypeAnnotation, expected_kind: &str) -> Option<bool> {
  match ty {
    CalcitTypeAnnotation::Nullable(inner) => {
      if expected_kind == "nil" {
        None
      } else if static_type_predicate_matches_kind(inner, expected_kind) == Some(false) {
        Some(false)
      } else {
        None
      }
    }
    _ => static_runtime_type_kind(ty).map(|actual| actual == expected_kind),
  }
}

fn type_of_equality_predicate(
  head: Option<&Calcit>,
  left: Option<&Calcit>,
  right: Option<&Calcit>,
) -> Option<(Arc<str>, &'static str)> {
  if !is_core_equality(head) {
    return None;
  }
  let extract_type_of_local = |expr: &Calcit| -> Option<Arc<str>> {
    let Calcit::List(items) = expr else { return None };
    if items.len() != 2 || !matches!(items.first(), Some(Calcit::Proc(CalcitProc::TypeOf))) {
      return None;
    }
    local_or_symbol_name(items.get(1)?)
  };
  let extract_kind_tag = |expr: &Calcit| -> Option<&'static str> {
    let Calcit::Tag(tag) = expr else { return None };
    CalcitTypeAnnotation::runtime_type_kind_tag(tag.ref_str())
  };
  let (left, right) = (left?, right?);
  match (extract_type_of_local(left), extract_kind_tag(right)) {
    (Some(sym), Some(kind)) => Some((sym, kind)),
    _ => match (extract_type_of_local(right), extract_kind_tag(left)) {
      (Some(sym), Some(kind)) => Some((sym, kind)),
      _ => None,
    },
  }
}

pub(in crate::runner) fn static_type_predicate_truth(cond_form: &Calcit, scope_types: &ScopeTypes) -> Option<bool> {
  let Calcit::List(items) = cond_form else {
    return None;
  };
  let lookup_target_type = |target: &Calcit| -> Option<Arc<CalcitTypeAnnotation>> {
    match target {
      Calcit::Local(local) => Some(scope_types.get(&local.sym).cloned().unwrap_or_else(|| local.type_info.clone())),
      Calcit::Symbol { sym, .. } => scope_types.get(sym).cloned(),
      _ => None,
    }
  };
  if items.len() == 3
    && matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStructMatches)))
    && let Some(target_ty) = items.get(1).and_then(&lookup_target_type)
    && let Some((_, expected_struct_annot)) = struct_origin_binding(items.get(1), items.get(2))
  {
    if let Some(expected_struct) = expected_struct_annot.resolve_to_struct() {
      if matches!(target_ty.as_ref(), CalcitTypeAnnotation::Nullable(_)) {
        return None;
      }
      // Keep runtime `&struct:matches?` checks on struct values executable during
      // ordinary compilation, since `defimpl` methods can be dynamically attached
      // to unrelated structs via `impl-traits`. Only `:cases` verification may
      // fold nominal struct-origin comparisons statically.
      if in_case_body_verification()
        && let Some(actual_struct) = target_ty.resolve_to_struct()
      {
        return Some(actual_struct.name == expected_struct.name && actual_struct.definition_ref == expected_struct.definition_ref);
      }
      if static_type_predicate_matches_kind(target_ty.as_ref(), "struct") == Some(false) {
        return Some(false);
      }
    }
    return None;
  }
  if items.len() == 3
    && let Some((sym, expected_kind)) = type_of_equality_predicate(items.first(), items.get(1), items.get(2))
  {
    let target_ty = scope_types.get(&sym)?;
    return static_type_predicate_matches_kind(target_ty.as_ref(), expected_kind);
  }
  if items.len() != 2 {
    return None;
  }
  let pred_name = core_predicate_name(items.first())?;
  let target_ty = items.get(1).and_then(lookup_target_type)?;
  if pred_name == "non-nil?" {
    return static_type_predicate_matches_kind(target_ty.as_ref(), "nil").map(|is_nil| !is_nil);
  }
  let expected_kind = predicate_target_kind(pred_name)?;
  static_type_predicate_matches_kind(target_ty.as_ref(), expected_kind)
}

pub(in crate::runner::preprocess) struct PredicateNarrowing {
  pub(in crate::runner::preprocess) true_binding: Option<(Arc<str>, Arc<CalcitTypeAnnotation>)>,
  pub(in crate::runner::preprocess) false_binding: Option<(Arc<str>, Arc<CalcitTypeAnnotation>)>,
}

/// `&number:fits? value :tag` verifies at runtime that a number fits the given
/// numeric refinement range (`:int8`..`:float64`). When `:tag` is a known refinement
/// and the binding is not already proven for it, the true branch narrows to that refinement.
fn number_fits_binding(
  target: Option<&Calcit>,
  tag: Option<&Calcit>,
  scope_types: &ScopeTypes,
) -> Option<(Arc<str>, Arc<CalcitTypeAnnotation>)> {
  let sym = local_or_symbol_name(target?)?;
  let Calcit::Tag(tag) = tag? else {
    return None;
  };
  let refinement = calcit::CalcitNumericRefinement::from_name(tag.ref_str())?;
  let narrowed = Arc::new(CalcitTypeAnnotation::Numeric(refinement));
  if scope_types.get(&sym).is_some_and(|current| current.is_proven_for(&narrowed)) {
    return None;
  }
  Some((sym, narrowed))
}

/// `&struct:matches? value Def` checks a value's runtime Struct origin. When `Def`
/// is a non-generic top-level StructDef, the true branch holds that nominal type.
fn struct_origin_binding(value: Option<&Calcit>, definition: Option<&Calcit>) -> Option<(Arc<str>, Arc<CalcitTypeAnnotation>)> {
  let sym = local_or_symbol_name(value?)?;
  let Calcit::Import(CalcitImport { ns, def, .. }) = definition? else {
    return None;
  };
  let nominal = CalcitTypeAnnotation::TypeRef(Arc::from(format!("{ns}/{def}")), Arc::new(vec![]));
  let struct_def = nominal.resolve_to_struct()?;
  if !struct_def.generics.is_empty() {
    return None;
  }
  Some((sym, Arc::new(nominal)))
}

/// Equality with a literal supplies local evidence for Tag, String, Number or
/// Bool. Declared guards need portable evidence for open values. The false branch
/// learns nothing, and only core equality counts, in either operand order.
fn literal_equality_binding(
  head: Option<&Calcit>,
  left: Option<&Calcit>,
  right: Option<&Calcit>,
  scope_types: &ScopeTypes,
) -> Option<(Arc<str>, Arc<CalcitTypeAnnotation>)> {
  if !is_core_equality(head) {
    return None;
  }
  let literal_kind = |value: &Calcit| match value {
    Calcit::Tag(_) => Some(tag_annotation("tag")),
    Calcit::Str(_) => Some(tag_annotation("string")),
    Calcit::Number(_) => Some(tag_annotation("number")),
    Calcit::Bool(_) => Some(tag_annotation("bool")),
    _ => None,
  };
  let (left, right) = (left?, right?);
  let (sym, kind) = match (local_or_symbol_name(left), local_or_symbol_name(right)) {
    (Some(sym), None) => (sym, literal_kind(right)?),
    (None, Some(sym)) => (sym, literal_kind(left)?),
    _ => return None,
  };
  // Keep a binding that is already at least as precise, such as a numeric refinement.
  if scope_types.get(&sym).is_some_and(|current| current.is_proven_for(&kind)) {
    return None;
  }
  Some((sym, kind))
}

/// The value kind a type predicate establishes for its target in the true
/// branch. Nullability predicates are not kind refinements and return `None`.
pub(in crate::runner::preprocess) fn kind_predicate_refinement(
  cond_form: &Calcit,
  scope_types: &ScopeTypes,
) -> Option<(Arc<str>, Arc<CalcitTypeAnnotation>)> {
  let (symbol, narrowed) = extract_predicate_bindings(cond_form, scope_types).true_binding?;
  match narrowed.as_ref() {
    CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Nullable(_) => None,
    _ => Some((symbol, narrowed)),
  }
}

pub(in crate::runner::preprocess) fn extract_predicate_bindings(cond_form: &Calcit, scope_types: &ScopeTypes) -> PredicateNarrowing {
  extract_predicate_bindings_with_literal_equality(cond_form, scope_types, true)
}

pub(in crate::runner::preprocess) fn extract_predicate_bindings_with_literal_equality(
  cond_form: &Calcit,
  scope_types: &ScopeTypes,
  allow_literal_equality: bool,
) -> PredicateNarrowing {
  let empty = PredicateNarrowing {
    true_binding: None,
    false_binding: None,
  };
  let Calcit::List(items) = cond_form else {
    return empty;
  };
  if items.len() == 3
    && matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeStructMatches)))
    && let Some(binding) = struct_origin_binding(items.get(1), items.get(2))
  {
    return PredicateNarrowing {
      true_binding: Some(binding),
      false_binding: None,
    };
  }
  if items.len() == 3
    && matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeNumberFits)))
    && let Some(binding) = number_fits_binding(items.get(1), items.get(2), scope_types)
  {
    return PredicateNarrowing {
      true_binding: Some(binding),
      false_binding: None,
    };
  }
  if items.len() == 3
    && let Some((sym, kind)) = type_of_equality_predicate(items.first(), items.get(1), items.get(2))
  {
    // Native `type-of` distinguishes `:macro` from `:fn`; do not bind `:macro` to `DynFn`.
    // Also preserve an existing annotation whose runtime kind already matches `kind`
    // (for example `Tuple<Tag, Number>` matching `:list`) instead of widening it.
    let true_binding = if kind == "macro" {
      None
    } else if kind == "list"
      && scope_types
        .get(&sym)
        .is_some_and(|current| matches!(current.as_ref(), CalcitTypeAnnotation::Syntax(_)))
    {
      Some((sym, syntax_list_annotation()))
    } else {
      let narrowed = tag_annotation(kind);
      let already_matches = scope_types.get(&sym).is_some_and(|current| {
        current.is_proven_for(&narrowed) || static_type_predicate_matches_kind(current.as_ref(), kind) == Some(true)
      });
      (!already_matches).then_some((sym, narrowed))
    };
    return PredicateNarrowing {
      true_binding,
      false_binding: None,
    };
  }
  if allow_literal_equality
    && items.len() == 3
    && let Some(binding) = literal_equality_binding(items.first(), items.get(1), items.get(2), scope_types)
  {
    return PredicateNarrowing {
      true_binding: Some(binding),
      false_binding: None,
    };
  }
  if items.len() != 2 {
    return empty;
  }
  // A Bool-returning user function is not a type guard merely because its
  // definition has the same short name as a core predicate.
  let Some(pred_name) = core_predicate_name(items.first()) else {
    return empty;
  };
  let Some(target) = items.get(1) else { return empty };
  let Some(sym) = local_or_symbol_name(target) else { return empty };

  // Simple type predicates: narrow the true branch to the asserted type.
  if let Some(guard) = bundled_predicate_guards().get(pred_name) {
    let current = scope_types.get(&sym).or(match target {
      Calcit::Local(local) => Some(&local.type_info),
      _ => None,
    });
    let narrowed = if matches!(pred_name, "list?" | "&list?")
      && current.is_some_and(|current| matches!(current.as_ref(), CalcitTypeAnnotation::Syntax(_)))
    {
      syntax_list_annotation()
    } else if let Some(current) = current
      && !matches!(current.as_ref(), CalcitTypeAnnotation::Dynamic)
      && current.is_proven_for(guard)
    {
      current.clone()
    } else {
      guard.clone()
    };
    return PredicateNarrowing {
      true_binding: Some((sym, narrowed)),
      false_binding: None,
    };
  }

  // JavaScript host nullability uses dedicated predicates (`js-nullish?` /
  // `js-present?`) so the FFI boundary stays visible.
  match pred_name {
    "nil?" => PredicateNarrowing {
      true_binding: Some((sym, Arc::new(CalcitTypeAnnotation::Nil))),
      false_binding: None,
    },
    "non-nil?" => PredicateNarrowing {
      true_binding: None,
      false_binding: Some((sym, Arc::new(CalcitTypeAnnotation::Nil))),
    },
    "js-nullish?" => {
      let false_binding = unwrap_nullable_binding(&sym, scope_types);
      PredicateNarrowing {
        true_binding: Some((sym, Arc::new(CalcitTypeAnnotation::Nullable(calcit::DYNAMIC_TYPE.clone())))),
        false_binding,
      }
    }
    "js-present?" => {
      let true_binding = unwrap_nullable_binding(&sym, scope_types);
      PredicateNarrowing {
        true_binding,
        false_binding: Some((sym, Arc::new(CalcitTypeAnnotation::Nullable(calcit::DYNAMIC_TYPE.clone())))),
      }
    }
    _ => empty,
  }
}
