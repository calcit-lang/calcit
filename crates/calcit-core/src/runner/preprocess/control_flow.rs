use super::*;

// tradition rule for processing exprs
pub fn preprocess_each_items(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let mut xs: FingerVec<Calcit> = FingerVec::from(&[Calcit::Syntax(head.to_owned(), Arc::from(head_ns))]);
  args.traverse_result::<CalcitErr>(&mut |a| {
    let form = preprocess_expr(a, ctx.scope_defs, ctx.scope_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack)?;
    xs = xs.push_right(form);
    Ok(())
  })?;
  Ok(Calcit::List(Arc::new(xs.into())))
}

/// Carry invalidated read evidence out of nested evaluation scopes, without
/// exporting branch refinements or a shadowing let binding to its parent.
pub(super) fn propagate_scope_widening(parent: &mut ScopeTypes, after: &ScopeTypes, refinements: &ScopeTypes, shadowed: Option<&str>) {
  let widened: Vec<_> = parent
    .iter()
    .filter_map(|(name, current)| {
      if shadowed == Some(name.as_ref()) {
        return None;
      }
      let before = refinements.get(name).unwrap_or(current);
      let after = after.get(name)?;
      (after != before && !after.is_proven_for(before)).then(|| {
        (
          name.clone(),
          type_inference::join_return_types(current.clone(), after.clone()).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()),
        )
      })
    })
    .collect();
  let incomplete_impls: Vec<_> = parent
    .keys()
    .filter(|name| shadowed != Some(name.as_ref()) && after.has_incomplete_impls(name))
    .cloned()
    .collect();
  for (name, annotation) in widened {
    parent.annotate(name, annotation);
  }
  for name in incomplete_impls {
    parent.mark_incomplete_impls(name);
  }
}

pub(super) fn is_local_assignment(head: &Calcit) -> bool {
  matches!(head, Calcit::Symbol { sym, .. } if matches!(sym.as_ref(), "set!" | "calcit.js/set!"))
    || matches!(
      head,
      Calcit::Import(import)
        if matches!(import.ns.as_ref(), calcit::CORE_NS | crate::ffi_boundary::JS_FFI_NS)
          && import.def.as_ref() == "set!"
    )
}

pub(super) fn preprocess_if(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if args.len() < 2 {
    return preprocess_each_items(head, head_ns, args, ctx);
  }
  if args.len() > 3 {
    return Err(
      CalcitErr::use_msg_stack(
        CalcitErrKind::Syntax,
        format!("if expects 2 or 3 arguments, got {}", args.len()),
        ctx.call_stack,
      )
      .with_code("E_IF_ARITY"),
    );
  }

  let cond_form = preprocess_expr(
    args.first().unwrap(),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;

  check_if_condition_is_bool(
    head_ns,
    args.first().unwrap(),
    &cond_form,
    args
      .first()
      .and_then(option_check_location)
      .or_else(|| preferred_source_call_location(None, ctx.call_stack)),
    ctx,
  );

  let raw_cond_is_bool_literal = matches!(args.first(), Some(Calcit::Bool(_)));
  let narrowing = condition_evidence::infer(&cond_form, ctx.scope_types);
  let tail_signature = tail_context::take_for_current();
  // Prune statically unreachable branches during `:cases` body verification, and
  // outside it whenever a non-literal condition is proven dead without side
  // effects (e.g. macro-expanded `struct?` / `list?` / `map?` dispatch under #2944).
  // Hand-written `if true` / `if false` literals keep checking both branches.
  let prune_dead_branches = in_case_body_verification() || (!raw_cond_is_bool_literal && narrowing.preserves_locals);
  let prune_true = prune_dead_branches && !narrowing.true_reachable && narrowing.false_reachable;
  let prune_false = prune_dead_branches && narrowing.true_reachable && !narrowing.false_reachable;

  let mut true_scope_types = ctx.scope_types.clone();
  let true_form = if prune_true {
    None
  } else {
    for (sym, inferred) in &narrowing.when_true {
      true_scope_types.refine(sym.clone(), inferred.clone());
    }
    let true_tail = tail_context::TailScope::offer(tail_signature.clone());
    let form = preprocess_expr(
      args.get(1).unwrap(),
      ctx.scope_defs,
      &mut true_scope_types,
      ctx.file_ns,
      ctx.check_warnings,
      ctx.call_stack,
    )?;
    drop(true_tail);
    Some(form)
  };

  let false_form = if prune_false {
    None
  } else if let Some(false_branch) = args.get(2) {
    let mut false_scope_types = ctx.scope_types.clone();
    for (sym, inferred) in &narrowing.when_false {
      false_scope_types.refine(sym.clone(), inferred.clone());
    }
    let _false_tail = tail_context::TailScope::offer(tail_signature);
    let form = preprocess_expr(
      false_branch,
      ctx.scope_defs,
      &mut false_scope_types,
      ctx.file_ns,
      ctx.check_warnings,
      ctx.call_stack,
    )?;
    if !matches!(cond_form, Calcit::Bool(true)) {
      propagate_scope_widening(ctx.scope_types, &false_scope_types, &narrowing.when_false, None);
    }
    Some(form)
  } else {
    None
  };
  if !prune_true && !matches!(cond_form, Calcit::Bool(false)) {
    propagate_scope_widening(ctx.scope_types, &true_scope_types, &narrowing.when_true, None);
  }

  let preserve_condition = |cond_form: Calcit, branch: Calcit| {
    if in_case_body_verification() || matches!(cond_form, Calcit::Bool(_)) {
      branch
    } else {
      // Preserve runtime evaluation and failure behavior of non-literal conditions
      // when pruning an unreachable branch outside `:cases` verification (#2944).
      generated_call(vec![
        Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(head_ns)),
        Calcit::from(CalcitList::default()),
        cond_form,
        branch,
      ])
    }
  };
  if prune_false {
    return Ok(preserve_condition(cond_form, true_form.expect("live true branch was preprocessed")));
  }
  if prune_true {
    return Ok(preserve_condition(cond_form, false_form.unwrap_or(Calcit::Unit)));
  }

  let true_form = true_form.expect("live true branch was preprocessed");

  // P7: constant folding — eliminate dead branch only when condition is a Bool literal (#2881)
  match &cond_form {
    Calcit::Bool(true) => return Ok(true_form),
    Calcit::Bool(false) => return Ok(false_form.unwrap_or(Calcit::Unit)),
    _ => {}
  }

  let mut xs: FingerVec<Calcit> = FingerVec::from(&[Calcit::Syntax(head.to_owned(), Arc::from(head_ns))]);
  xs = xs.push_right(cond_form);
  xs = xs.push_right(true_form);
  if let Some(f) = false_form {
    xs = xs.push_right(f);
  }

  Ok(Calcit::List(Arc::new(xs.into())))
}

pub(super) fn in_case_body_verification() -> bool {
  IN_CASE_BODY_VERIFICATION.with(Cell::get)
}

pub(super) struct CaseBodyVerificationScope(pub(super) bool);

impl CaseBodyVerificationScope {
  pub(super) fn enter() -> Self {
    let previous = IN_CASE_BODY_VERIFICATION.with(|flag| flag.replace(true));
    Self(previous)
  }
}

impl Drop for CaseBodyVerificationScope {
  fn drop(&mut self) {
    IN_CASE_BODY_VERIFICATION.with(|flag| flag.set(self.0));
  }
}

pub(super) fn predicate_target_kind(pred_name: &str) -> Option<&'static str> {
  match pred_name {
    "list?" => Some("list"),
    "map?" => Some("map"),
    "set?" => Some("set"),
    "string?" => Some("string"),
    "number?" => Some("number"),
    "bool?" => Some("bool"),
    "nil?" => Some("nil"),
    "tag?" => Some("tag"),
    "symbol?" => Some("symbol"),
    "fn?" => Some("fn"),
    "struct?" => Some("struct"),
    "enum?" => Some("enum"),
    "struct-def?" => Some("struct-def"),
    "enum-def?" => Some("enum-def"),
    "ref?" => Some("ref"),
    "cirru-quote?" => Some("cirru-quote"),
    "buffer?" => Some("buffer"),
    "macro?" => Some("macro"),
    _ => None,
  }
}

pub(super) fn static_runtime_type_kind(ty: &CalcitTypeAnnotation) -> Option<&'static str> {
  use CalcitTypeAnnotation as T;
  match ty {
    T::Bool => Some("bool"),
    T::Number | T::Numeric(_) => Some("number"),
    T::String => Some("string"),
    T::Symbol => Some("symbol"),
    T::Tag => Some("tag"),
    T::List(_) | T::Tuple(_) => Some("list"),
    T::Map(_, _) => Some("map"),
    T::Set(_) => Some("set"),
    T::Fn(_) | T::DynFn => Some("fn"),
    T::Macro(_) => Some("macro"),
    T::Nil => Some("nil"),
    T::Unit => Some("unit"),
    T::Ref(_, _) => Some("ref"),
    T::Buffer => Some("buffer"),
    T::BufList => Some("buf-list"),
    T::CirruQuote => Some("cirru-quote"),
    T::Struct(_, _) | T::StructValue(_) => Some("struct"),
    T::StructDef(_) => Some("struct-def"),
    T::Enum(_, _) | T::EnumValue(_) | T::AnonymousEnum => Some("enum"),
    T::EnumDef(_) => Some("enum-def"),
    T::TypeRef(_, _) => {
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

pub(super) fn static_type_predicate_matches_kind(ty: &CalcitTypeAnnotation, expected_kind: &str) -> Option<bool> {
  match ty {
    CalcitTypeAnnotation::Nullable(inner, _) => {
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

pub(super) fn type_of_equality_predicate(
  head: Option<&Calcit>,
  left: Option<&Calcit>,
  right: Option<&Calcit>,
) -> Option<(Arc<str>, &'static str)> {
  let core_equality = match head? {
    Calcit::Proc(CalcitProc::NativeEquals) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => {
      ns.as_ref() == calcit::CORE_NS && def.as_ref() == "=" && program::has_bundled_core_source()
    }
    _ => false,
  };
  if !core_equality {
    return None;
  }
  let extract_type_of_local = |expr: &Calcit| -> Option<Arc<str>> {
    let Calcit::List(items) = expr else { return None };
    if items.len() != 2 || !matches!(items.first(), Some(Calcit::Proc(CalcitProc::TypeOf))) {
      return None;
    }
    match items.get(1)? {
      Calcit::Local(local) => Some(local.sym.clone()),
      Calcit::Symbol { sym, .. } => Some(sym.clone()),
      _ => None,
    }
  };
  let extract_kind_tag = |expr: &Calcit| -> Option<&'static str> {
    let Calcit::Tag(tag) = expr else { return None };
    match tag.ref_str() {
      "bool" => Some("bool"),
      "number" => Some("number"),
      "string" => Some("string"),
      "symbol" => Some("symbol"),
      "tag" => Some("tag"),
      "list" => Some("list"),
      "map" => Some("map"),
      "set" => Some("set"),
      "fn" => Some("fn"),
      "macro" => Some("macro"),
      "nil" => Some("nil"),
      "unit" => Some("unit"),
      "ref" => Some("ref"),
      "buffer" => Some("buffer"),
      "buf-list" => Some("buf-list"),
      "cirru-quote" => Some("cirru-quote"),
      "struct" => Some("struct"),
      "struct-def" => Some("struct-def"),
      "enum" => Some("enum"),
      "enum-def" => Some("enum-def"),
      _ => None,
    }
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
      if matches!(target_ty.as_ref(), CalcitTypeAnnotation::Nullable(_, _)) {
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
  let pred_name = match items.first() {
    Some(Calcit::Import(CalcitImport { ns, def, .. })) if ns.as_ref() == calcit::CORE_NS && program::has_bundled_core_source() => {
      def.as_ref()
    }
    Some(Calcit::Proc(proc)) => proc.as_ref(),
    _ => return None,
  };
  let target_ty = items.get(1).and_then(lookup_target_type)?;
  if pred_name == "non-nil?" {
    return static_type_predicate_matches_kind(target_ty.as_ref(), "nil").map(|is_nil| !is_nil);
  }
  let expected_kind = predicate_target_kind(pred_name)?;
  static_type_predicate_matches_kind(target_ty.as_ref(), expected_kind)
}

pub(super) struct PredicateNarrowing {
  pub(super) true_binding: Option<(Arc<str>, Arc<CalcitTypeAnnotation>)>,
  pub(super) false_binding: Option<(Arc<str>, Arc<CalcitTypeAnnotation>)>,
}

/// `&number:fits? value :tag` verifies at runtime that a number fits the given
/// numeric refinement range (`:int8`..`:float64`). When `:tag` is a known refinement
/// and the binding is not already proven for it, the true branch narrows to that refinement.
fn number_fits_binding(
  target: Option<&Calcit>,
  tag: Option<&Calcit>,
  scope_types: &ScopeTypes,
) -> Option<(Arc<str>, Arc<CalcitTypeAnnotation>)> {
  let sym = match target? {
    Calcit::Local(local) => local.sym.to_owned(),
    Calcit::Symbol { sym, .. } => sym.to_owned(),
    _ => return None,
  };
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
pub(super) fn struct_origin_binding(
  value: Option<&Calcit>,
  definition: Option<&Calcit>,
) -> Option<(Arc<str>, Arc<CalcitTypeAnnotation>)> {
  let sym = match value? {
    Calcit::Local(local) => local.sym.to_owned(),
    Calcit::Symbol { sym, .. } => sym.to_owned(),
    _ => return None,
  };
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
pub(super) fn literal_equality_binding(
  head: Option<&Calcit>,
  left: Option<&Calcit>,
  right: Option<&Calcit>,
  scope_types: &ScopeTypes,
) -> Option<(Arc<str>, Arc<CalcitTypeAnnotation>)> {
  let core_equality = match head? {
    Calcit::Proc(CalcitProc::NativeEquals) => true,
    Calcit::Import(CalcitImport { ns, def, .. }) => {
      ns.as_ref() == calcit::CORE_NS && def.as_ref() == "=" && program::has_bundled_core_source()
    }
    _ => false,
  };
  if !core_equality {
    return None;
  }
  let local_name = |value: &Calcit| match value {
    Calcit::Local(local) => Some(local.sym.to_owned()),
    Calcit::Symbol { sym, .. } => Some(sym.to_owned()),
    _ => None,
  };
  let literal_kind = |value: &Calcit| match value {
    Calcit::Tag(_) => Some(tag_annotation("tag")),
    Calcit::Str(_) => Some(tag_annotation("string")),
    Calcit::Number(_) => Some(tag_annotation("number")),
    Calcit::Bool(_) => Some(tag_annotation("bool")),
    _ => None,
  };
  let (left, right) = (left?, right?);
  let (sym, kind) = match (local_name(left), local_name(right)) {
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
pub(super) fn kind_predicate_refinement(cond_form: &Calcit, scope_types: &ScopeTypes) -> Option<(Arc<str>, Arc<CalcitTypeAnnotation>)> {
  let (symbol, narrowed) = extract_predicate_bindings(cond_form, scope_types).true_binding?;
  match narrowed.as_ref() {
    CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Nullable(_, _) => None,
    _ => Some((symbol, narrowed)),
  }
}

pub(super) fn extract_predicate_bindings(cond_form: &Calcit, scope_types: &ScopeTypes) -> PredicateNarrowing {
  extract_predicate_bindings_with_literal_equality(cond_form, scope_types, true)
}

pub(super) fn extract_predicate_bindings_with_literal_equality(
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
      Some((
        sym,
        Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(
          MacroSyntaxType::Syntax,
        ))))),
      ))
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
  let Some(pred_name) = (match items.first() {
    Some(Calcit::Import(CalcitImport { ns, def, .. })) if ns.as_ref() == calcit::CORE_NS && program::has_bundled_core_source() => {
      Some(def.as_ref())
    }
    Some(Calcit::Proc(proc)) => Some(proc.as_ref()),
    _ => None,
  }) else {
    return empty;
  };
  let Some(target) = items.get(1) else { return empty };
  let sym = match target {
    Calcit::Local(local) => local.sym.to_owned(),
    Calcit::Symbol { sym, .. } => sym.to_owned(),
    _ => return empty,
  };

  // Simple type predicates: narrow the true branch to the asserted type
  if let Some(guard) = bundled_predicate_guards().get(pred_name) {
    let current = scope_types.get(&sym).or(match target {
      Calcit::Local(local) => Some(&local.type_info),
      _ => None,
    });
    let narrowed = if matches!(pred_name, "list?" | "&list?")
      && current.is_some_and(|current| matches!(current.as_ref(), CalcitTypeAnnotation::Syntax(_)))
    {
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(
        MacroSyntaxType::Syntax,
      )))))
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

  // Nil predicates narrow only inferred nil joins. JavaScript host
  // nullability uses dedicated predicates so the FFI boundary stays visible.
  match pred_name {
    "nil?" => {
      let false_binding = scope_types.get(&sym).and_then(|current| {
        if let CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) = current.as_ref() {
          Some((sym.clone(), inner.clone()))
        } else {
          None
        }
      });
      PredicateNarrowing {
        true_binding: Some((sym, Arc::new(CalcitTypeAnnotation::Nil))),
        false_binding,
      }
    }
    "non-nil?" => {
      let true_binding = scope_types.get(&sym).and_then(|current| {
        if let CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) = current.as_ref() {
          Some((sym.clone(), inner.clone()))
        } else {
          None
        }
      });
      PredicateNarrowing {
        true_binding,
        false_binding: Some((sym, Arc::new(CalcitTypeAnnotation::Nil))),
      }
    }
    "js-nullish?" => {
      let false_binding = scope_types.get(&sym).and_then(|current| {
        if let CalcitTypeAnnotation::Nullable(inner, NullableOrigin::JsHost) = current.as_ref() {
          Some((sym.clone(), inner.clone()))
        } else {
          None
        }
      });
      PredicateNarrowing {
        true_binding: Some((
          sym,
          Arc::new(CalcitTypeAnnotation::Nullable(calcit::DYNAMIC_TYPE.clone(), NullableOrigin::JsHost)),
        )),
        false_binding,
      }
    }
    "js-present?" => {
      let true_binding = scope_types.get(&sym).and_then(|current| {
        if let CalcitTypeAnnotation::Nullable(inner, NullableOrigin::JsHost) = current.as_ref() {
          Some((sym.clone(), inner.clone()))
        } else {
          None
        }
      });
      PredicateNarrowing {
        true_binding,
        false_binding: Some((
          sym,
          Arc::new(CalcitTypeAnnotation::Nullable(calcit::DYNAMIC_TYPE.clone(), NullableOrigin::JsHost)),
        )),
      }
    }
    _ => empty,
  }
}

pub(super) fn resolve_enum_type_for_match(
  type_ref: &CalcitTypeAnnotation,
  file_ns: &str,
  scope_types: &ScopeTypes,
) -> Option<calcit::CalcitEnumDef> {
  if let Some(enum_def) = type_ref.resolve_to_enum() {
    return Some(enum_def);
  }
  let CalcitTypeAnnotation::TypeRef(name, _) = type_ref else {
    return None;
  };
  let stripped = name.trim_start_matches('\'').trim_start_matches(':');
  let short_name = stripped.rsplit('/').next().unwrap_or(stripped);
  if let Some(local_type) = scope_types.get(stripped).or_else(|| scope_types.get(short_name)) {
    if let CalcitTypeAnnotation::EnumDef(enum_def) = local_type.as_ref() {
      return Some(enum_def.as_ref().to_owned());
    }
    if let Some(enum_def) = local_type.resolve_to_enum() {
      return Some(enum_def);
    }
  }
  let (target_ns, target_def) = if let Some((ns, def)) = stripped.rsplit_once('/') {
    (Arc::from(ns), Arc::from(def))
  } else if program::has_def_code(file_ns, stripped) {
    (Arc::from(file_ns), Arc::from(stripped))
  } else if let Some(target_ns) = program::lookup_def_target_in_import(file_ns, stripped) {
    (target_ns, Arc::from(stripped))
  } else {
    (Arc::from(calcit::CORE_NS), Arc::from(stripped))
  };
  match resolve_program_value_for_preprocess(&target_ns, &target_def, None) {
    Some(Calcit::EnumDef(enum_def)) => Some(enum_def.as_ref().to_owned()),
    Some(Calcit::Struct(struct_value)) => calcit::CalcitEnumDef::from_struct(struct_value).ok(),
    _ => None,
  }
}

pub(super) fn is_match_wildcard(pattern: &Calcit) -> bool {
  matches!(
    pattern,
    Calcit::Symbol { sym, .. } | Calcit::Local(CalcitLocal { sym, .. }) if sym.as_ref() == "_"
  )
}

/// Arrange validated match branches by enum declaration slot. The final slot
/// stores an optional trailing wildcard branch. Decline forms whose source
/// order carries semantics that an indexed table cannot preserve.
pub(super) fn build_indexed_match_table(enum_def: &calcit::CalcitEnumDef, branches: &[Calcit]) -> Option<Calcit> {
  let mut slots = vec![Calcit::Nil; enum_def.variants().len() + 1];
  let wildcard_slot = enum_def.variants().len();

  for (branch_idx, branch) in branches.iter().enumerate() {
    let Calcit::List(pair) = branch else { return None };
    if pair.len() != 2 {
      return None;
    }
    let pattern = &pair[0];
    if is_match_wildcard(pattern) {
      if branch_idx + 1 != branches.len() || !matches!(slots[wildcard_slot], Calcit::Nil) {
        return None;
      }
      branch.clone_into(&mut slots[wildcard_slot]);
      continue;
    }

    let Calcit::List(pattern_items) = pattern else { return None };
    let Some(Calcit::Tag(tag)) = pattern_items.first() else {
      return None;
    };
    let variant_idx = enum_def.variant_index(tag)?;
    if !matches!(slots[variant_idx], Calcit::Nil) {
      return None;
    }
    branch.clone_into(&mut slots[variant_idx]);
  }

  Some(Calcit::from(CalcitList::Vector(slots)))
}

/// A `match` branch pattern that compares by value instead of destructuring an enum.
pub(super) fn is_match_literal_pattern(pattern: &Calcit) -> bool {
  matches!(
    pattern,
    Calcit::Tag(_) | Calcit::Str(_) | Calcit::Number(_) | Calcit::Bool(_) | Calcit::Nil
  )
}

/// Short type name used in literal `match` diagnostics.
pub(super) fn match_literal_kind(pattern: &Calcit) -> &'static str {
  match pattern {
    Calcit::Tag(_) => "tag",
    Calcit::Str(_) => "string",
    Calcit::Number(_) => "number",
    Calcit::Bool(_) => "bool",
    _ => "nil",
  }
}

/// Lower `match` over literal patterns (`:tag`, `|str`, `1`, `true`, `nil`, plus an optional trailing `_`)
/// into `&let` + an `if` chain, so every backend shares the existing value-equality semantics.
/// Returns `None` when the form uses enum patterns, which stay on the enum path.
pub(super) fn try_lower_literal_match(args: &CalcitList, ctx: &mut PreprocessContext) -> Result<Option<Calcit>, CalcitErr> {
  let mut pairs: Vec<(&Calcit, &Calcit)> = vec![];
  let mut has_literal = false;
  for branch in args.iter().skip(1) {
    let Calcit::List(pair) = branch else {
      return Ok(None);
    };
    if pair.len() != 2 {
      return Ok(None);
    }
    has_literal |= is_match_literal_pattern(&pair[0]);
    pairs.push((&pair[0], &pair[1]));
  }
  if !has_literal {
    return Ok(None);
  }

  let mut literals: Vec<(&Calcit, &Calcit)> = vec![];
  let mut default_body: Option<&Calcit> = None;
  for (idx, (pattern, body)) in pairs.iter().enumerate() {
    match pattern {
      Calcit::Symbol { sym, .. } if sym.as_ref() == "_" => {
        if idx + 1 != pairs.len() {
          return Err(
            CalcitErr::use_msg_stack_location(
              CalcitErrKind::Syntax,
              "match wildcard `_` must be the last branch of a literal match".to_owned(),
              ctx.call_stack,
              pattern.get_location(),
            )
            .with_code("E_MATCH_WILDCARD_NOT_LAST"),
          );
        }
        default_body = Some(body);
      }
      p if is_match_literal_pattern(p) => {
        if let Some((previous, _)) = literals.iter().find(|(seen, _)| *seen == *pattern) {
          gen_check_warning_code(
            format!(
              "[Error] match: duplicated literal pattern `{previous}`, later branch is unreachable, at {}/{}",
              ctx.file_ns,
              ctx.call_stack.0.first().map(|f| f.def.as_ref()).unwrap_or("?")
            ),
            "E_MATCH_DUPLICATE_PATTERN",
            ctx.file_ns,
            ctx.check_warnings,
          );
        }
        literals.push((pattern, body));
      }
      other => {
        return Err(
          CalcitErr::use_msg_stack_location(
            CalcitErrKind::Syntax,
            format!("match mixes literal patterns with enum pattern, got: {other}"),
            ctx.call_stack,
            other.get_location(),
          )
          .with_code("E_MATCH_MIXED_PATTERNS"),
        );
      }
    }
  }

  let file_ns = ctx.file_ns;
  let value_sym = generated_path_symbol("match_v", file_ns, ctx.call_stack)?;
  let mut chain = match default_body {
    Some(body) => body.to_owned(),
    None => generated_call(vec![
      Calcit::Proc(CalcitProc::Raise),
      generated_core_call(
        "str-spaced",
        vec![
          Calcit::Str(Arc::from("match: no matching branch for literal value:")),
          value_sym.to_owned(),
        ],
        file_ns,
      ),
    ]),
  };
  for (pattern, body) in literals.iter().rev() {
    chain = generated_if(
      generated_call(vec![
        Calcit::Proc(CalcitProc::NativeEquals),
        value_sym.to_owned(),
        (*pattern).to_owned(),
      ]),
      (*body).to_owned(),
      chain,
      file_ns,
    );
  }
  let lowered = generated_let(value_sym, args[0].to_owned(), chain, file_ns);
  // The lowered form stands for the match, so its branches take the same expected type.
  let _tail = tail_context::TailScope::forward();
  let processed = preprocess_expr(
    &lowered,
    ctx.scope_defs,
    ctx.scope_types,
    file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;

  // The matched value is the second element of the processed `&let` binding pair.
  if let Calcit::List(items) = &processed
    && let Some(Calcit::List(binding)) = items.get(1)
    && let Some(value_form) = binding.get(1)
    && let Some(value_type) = infer_type_from_expr(value_form, ctx.scope_types)
  {
    for (pattern, _) in literals.iter() {
      let mismatch = match (value_type.as_ref(), pattern) {
        (CalcitTypeAnnotation::Tag, p) => !matches!(p, Calcit::Tag(_) | Calcit::Nil),
        (CalcitTypeAnnotation::String, p) => !matches!(p, Calcit::Str(_) | Calcit::Nil),
        (CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_), p) => !matches!(p, Calcit::Number(_) | Calcit::Nil),
        (CalcitTypeAnnotation::Bool, p) => !matches!(p, Calcit::Bool(_) | Calcit::Nil),
        (t, _) if t.resolve_to_enum().is_some() => true,
        _ => false,
      };
      if mismatch {
        let hint = if value_type.resolve_to_enum().is_some() && matches!(pattern, Calcit::Tag(_)) {
          format!("; matching enum variants needs `({pattern})` instead of `{pattern}`")
        } else {
          String::new()
        };
        gen_check_warning_code(
          format!(
            "[Error] match: {} pattern `{pattern}` can never equal a value of type {}{hint}, at {}/{}",
            match_literal_kind(pattern),
            value_type.to_brief_string(),
            file_ns,
            ctx.call_stack.0.first().map(|f| f.def.as_ref()).unwrap_or("?")
          ),
          "E_MATCH_PATTERN_TYPE",
          file_ns,
          ctx.check_warnings,
        );
      }
    }
  }
  Ok(Some(processed))
}

/// Variants of core `Data` that `data-view` classifies with a type predicate, in declaration order.
/// `:other` is the complement of all of them and has no predicate.
pub(super) const DATA_VIEW_VARIANTS: [&str; 13] = [
  "nil", "bool", "number", "string", "tag", "symbol", "list", "map", "set", "fn", "enum", "struct", "ref",
];

/// Payload type of a `Data` variant, mirroring the `defenum Data` declaration in core. Binding the
/// lowered alias with this type keeps the evidence identical to the enum path: collection elements
/// stay Dynamic even when the matched expression has a more precise static type.
pub(super) fn data_view_payload_type(tag: &str) -> Arc<CalcitTypeAnnotation> {
  let open = || crate::calcit::DYNAMIC_TYPE.clone();
  Arc::new(match tag {
    "bool" => CalcitTypeAnnotation::Bool,
    "number" => CalcitTypeAnnotation::Number,
    "string" => CalcitTypeAnnotation::String,
    "tag" => CalcitTypeAnnotation::Tag,
    "symbol" => CalcitTypeAnnotation::Symbol,
    "list" => CalcitTypeAnnotation::List(open()),
    "map" => CalcitTypeAnnotation::Map(open(), open()),
    "set" => CalcitTypeAnnotation::Set(open()),
    _ => return open(),
  })
}

/// Head of the predicate that classifies one `Data` variant: a builtin proc where core has one.
pub(super) fn data_view_predicate(tag: &str, file_ns: &str) -> Option<Calcit> {
  if tag == "nil" {
    return Some(Calcit::Proc(CalcitProc::NilQuestion));
  }
  let (name, _) = bundled_predicate_guards()
    .iter()
    .find(|(_, guard)| matches!(guard.to_calcit(), Calcit::Tag(kind) if kind.ref_str() == tag))?;
  Some(name.parse::<CalcitProc>().map_or_else(|_| core_import(name, file_ns), Calcit::Proc))
}

/// Lower `match (data-view x)` into a chain of type predicates on `x`, so no `Data` value is built
/// and only the predicates for variants that have a branch run. Each payload binding aliases the
/// matched value, which the predicate narrows inside its branch.
/// Returns `None` for any shape the enum path should report on or handle itself: a shadowed
/// `data-view`, malformed or duplicated branches, unknown variants, wrong arity, or an `:other`
/// branch that is not preceded by a branch for every other variant (its complement would need
/// explicit tests, and the enum path already reports the missing variants).
pub(super) fn try_lower_data_view_match(args: &CalcitList, ctx: &mut PreprocessContext) -> Result<Option<Calcit>, CalcitErr> {
  let Some(Calcit::List(call)) = args.first() else {
    return Ok(None);
  };
  if call.len() != 2 || !matches!(&call[0], Calcit::Symbol { sym, .. } if sym.as_ref() == "data-view") {
    return Ok(None);
  }
  let head = preprocess_expr(
    &call[0],
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  if !matches!(&head, Calcit::Import(CalcitImport { ns, def, .. }) if &**ns == calcit::CORE_NS && &**def == "data-view")
    || !program::has_bundled_core_source()
  {
    return Ok(None);
  }

  // (variant tag, typed payload binding, body); the binding is None for `_` or a zero-payload variant.
  let mut arms: Vec<(&str, Option<Calcit>, &Calcit)> = vec![];
  let mut wildcard: Option<&Calcit> = None;
  for (idx, branch) in args.iter().enumerate().skip(1) {
    let Calcit::List(pair) = branch else {
      return Ok(None);
    };
    if pair.len() != 2 || wildcard.is_some() {
      return Ok(None);
    }
    match &pair[0] {
      Calcit::Symbol { sym, .. } if sym.as_ref() == "_" => {
        if idx + 1 != args.len() {
          return Ok(None);
        }
        wildcard = Some(&pair[1]);
      }
      Calcit::List(pattern) => {
        let Some(Calcit::Tag(tag)) = pattern.first() else {
          return Ok(None);
        };
        let tag = tag.ref_str();
        let arity = if tag == "other" || DATA_VIEW_VARIANTS.contains(&tag) {
          usize::from(tag != "nil")
        } else {
          return Ok(None);
        };
        if pattern.len() != arity + 1 || arms.iter().any(|(seen, _, _)| *seen == tag) {
          return Ok(None);
        }
        let binding = match pattern.get(1) {
          Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "_" => None,
          Some(Calcit::Symbol { sym, info, location }) => Some(Calcit::Local(CalcitLocal {
            idx: CalcitLocal::track_sym(sym),
            sym: sym.to_owned(),
            info: Arc::new(CalcitSymbolInfo {
              at_ns: info.at_ns.to_owned(),
              at_def: info.at_def.to_owned(),
            }),
            location: location.to_owned(),
            type_info: data_view_payload_type(tag),
          })),
          Some(_) => return Ok(None),
          None => None,
        };
        arms.push((tag, binding, &pair[1]));
      }
      _ => return Ok(None),
    }
  }
  let has_other = arms.iter().any(|(tag, _, _)| *tag == "other");
  let names_every_variant = DATA_VIEW_VARIANTS.iter().all(|name| arms.iter().any(|(tag, _, _)| tag == name));
  if arms.is_empty() || (has_other && (wildcard.is_some() || !names_every_variant)) {
    return Ok(None);
  }

  let file_ns = ctx.file_ns;
  let value_sym = generated_path_symbol("match_v", file_ns, ctx.call_stack)?;
  if let Calcit::Symbol { sym, .. } = &value_sym {
    DATA_VIEW_GUARD_LOCALS.with(|locals| locals.borrow_mut().insert(sym.clone()));
  }
  let bind_payload = |binding: &Option<Calcit>, body: &Calcit| match binding {
    Some(local) => generated_let(local.to_owned(), value_sym.to_owned(), body.to_owned(), file_ns),
    None => body.to_owned(),
  };

  let other_arm = arms.iter().find(|(tag, _, _)| *tag == "other");
  let mut chain = match (other_arm, wildcard) {
    (Some((_, binding, body)), _) => bind_payload(binding, body),
    (None, Some(body)) => body.to_owned(),
    (None, None) => {
      // Alphabetical, like the enum path's exhaustiveness report.
      let missing: BTreeSet<&str> = DATA_VIEW_VARIANTS
        .iter()
        .copied()
        .chain(["other"])
        .filter(|name| !arms.iter().any(|(tag, _, _)| tag == name))
        .collect();
      let missing: Vec<String> = missing.into_iter().map(|name| format!(":{name}")).collect();
      gen_check_warning_code(
        format!(
          "[Error] match on `Data` is not exhaustive. Missing variant(s): [{}], at {}/{}",
          missing.join(", "),
          file_ns,
          ctx.call_stack.0.first().map(|f| f.def.as_ref()).unwrap_or("?")
        ),
        "E_MATCH_NOT_EXHAUSTIVE",
        file_ns,
        ctx.check_warnings,
      );
      generated_call(vec![
        Calcit::Proc(CalcitProc::Raise),
        Calcit::Str(Arc::from("match: no matching branch for Data value")),
      ])
    }
  };
  for tag in DATA_VIEW_VARIANTS.iter().rev() {
    let Some((_, binding, body)) = arms.iter().find(|(arm_tag, _, _)| arm_tag == tag) else {
      continue;
    };
    let Some(predicate) = data_view_predicate(tag, file_ns) else {
      return Ok(None);
    };
    let mut test = generated_call(vec![predicate, value_sym.to_owned()]);
    if matches!(*tag, "enum" | "struct") {
      // `data-view` screens definitions into `:other` first, and `enum?` rejects an EnumDef.
      test = generated_if(
        generated_core_call("enum-def?", vec![value_sym.to_owned()], file_ns),
        Calcit::Bool(false),
        generated_if(
          generated_core_call("struct-def?", vec![value_sym.to_owned()], file_ns),
          Calcit::Bool(false),
          test,
          file_ns,
        ),
        file_ns,
      );
    }
    chain = generated_if(test, bind_payload(binding, body), chain, file_ns);
  }

  note_legacy_migration_core_call(calcit::CORE_NS, "data-view", derive_list_call_expr_location(call), file_ns);
  let lowered = generated_let(value_sym, call[1].to_owned(), chain, file_ns);
  let _tail = tail_context::TailScope::forward();
  Ok(Some(preprocess_expr(
    &lowered,
    ctx.scope_defs,
    ctx.scope_types,
    file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?))
}

/// Preprocess `match` syntax and perform exhaustiveness checking.
/// Input form (pair-based): `(match <value> (<pattern1> <body1>) (<pattern2> <body2>) ...)`
///
/// Each pattern is either:
/// - a list `(:tag binding1 binding2 ...)` for enum variant matching
/// - the symbol `_` for a wildcard/default case
pub(super) fn preprocess_match(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  process_match(head, head_ns, args, ctx, MacroSourcePhase::Check)
}

pub(super) fn process_match(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
  mut phase: MacroSourcePhase,
) -> Result<Calcit, CalcitErr> {
  let checking = matches!(phase, MacroSourcePhase::Check);
  // A generated lowering (for example typed `get` binding its receiver) can
  // re-preprocess an already indexed match `(match value EnumDef table)`.
  // Its branches were checked and compiled into the table; keep the form.
  if args.len() == 3 && matches!(args.get(1), Some(Calcit::EnumDef(_))) {
    return Ok(Calcit::from(args.push_left(Calcit::Syntax(head.to_owned(), Arc::from(head_ns)))));
  }
  if args.is_empty() {
    return Err(
      CalcitErr::use_msg_stack(
        CalcitErrKind::Syntax,
        "match expected a value expression and branches".to_owned(),
        ctx.call_stack,
      )
      .with_code("E_MATCH_SHAPE"),
    );
  }

  // After the value, remaining args are pairs: (pattern body) (pattern body) ...
  // Each pair is a 2-element list where first is the pattern and second is the body.
  // Cirru naturally creates this when each branch is on its own indented line.
  let branch_count = args.len() - 1;
  if branch_count == 0 {
    return Err(
      CalcitErr::use_msg_stack(
        CalcitErrKind::Syntax,
        "match expected value followed by (pattern body) pairs, got 0 branches".to_owned(),
        ctx.call_stack,
      )
      .with_code("E_MATCH_SHAPE"),
    );
  }

  if let Some(lowered) = try_lower_literal_match(args, ctx)? {
    return Ok(lowered);
  }

  if let Some(lowered) = try_lower_data_view_match(args, ctx)? {
    return Ok(lowered);
  }

  let mut xs: Vec<Calcit> = vec![Calcit::Syntax(head.to_owned(), Arc::from(head_ns))];

  // Each branch body produces the match's value, so it takes the type
  // expected from the match (#2733). The matched value never does.
  let expected = if checking { tail_context::take_for_current() } else { None };

  // Preprocess the value expression
  let value_form = phase.process(
    args.first().unwrap(),
    PreprocessContext::new(ctx.scope_defs, ctx.scope_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack),
  )?;

  // Try to infer enum type from the value expression for exhaustiveness checking
  // and payload typing. Applied generic arguments are kept so a matched payload
  // can be specialized instead of falling back to Dynamic.
  let inferred_match_type = infer_type_from_expr(&value_form, ctx.scope_types);
  if let Some(union_def) = inferred_match_type.as_deref().and_then(union_types::union_of_type) {
    // The lowered `&let` / `if` chain passes the offer on to each branch body.
    let _tail = tail_context::TailScope::offer(expected);
    return union_types::lower_union_match(&union_def, &value_form, args, ctx);
  }
  if union_types::has_type_pattern(args) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "type patterns such as `(String s)` need a value whose static type is a defunion; this value has type {}",
        inferred_match_type
          .as_deref()
          .map(|annotation| annotation.to_brief_string())
          .unwrap_or_else(|| "unknown".to_owned())
      ),
      "E_UNION_MATCH_PATTERN",
      ctx.call_stack,
      args.first().and_then(|value| value.get_location()),
    ));
  }
  let explicitly_open_match = explicit_open::reads_explicitly_open_local(&value_form);
  let enum_match = inferred_match_type.and_then(|t| match t.as_ref() {
    CalcitTypeAnnotation::EnumValue(enum_ref) => Some((enum_ref.as_ref().to_owned(), Arc::new(vec![]))),
    CalcitTypeAnnotation::Enum(enum_ref, args) => Some((enum_ref.as_ref().to_owned(), args.clone())),
    CalcitTypeAnnotation::TypeRef(_, args) => {
      resolve_enum_type_for_match(t.as_ref(), ctx.file_ns, ctx.scope_types).map(|enum_ref| (enum_ref, args.clone()))
    }
    CalcitTypeAnnotation::TypeSlot(name) => calcit::resolve_type_slot(name).and_then(|resolved| match resolved.as_ref() {
      CalcitTypeAnnotation::Enum(e, args) => Some((e.as_ref().to_owned(), args.clone())),
      CalcitTypeAnnotation::EnumValue(e) => Some((e.as_ref().to_owned(), Arc::new(vec![]))),
      _ => None,
    }),
    _ => None,
  });
  let enum_def = enum_match.as_ref().map(|(enum_def, _)| enum_def);
  let mut enum_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  if let Some((enum_def, applied_args)) = enum_match.as_ref() {
    for (name, applied) in enum_def.generics().iter().zip(applied_args.iter()) {
      // An explicitly open payload is evidence, not an unbound variable that
      // a branch join or a declared trait bound may narrow later.
      enum_bindings.insert(name.clone(), applied.clone());
    }
    for bound in enum_def.where_bounds() {
      if !enum_bindings.contains_key(&bound.name)
        && let Some(trait_type) = resolve_where_bound_type_for_body(bound, ctx.file_ns)
      {
        enum_bindings.insert(bound.name.clone(), trait_type);
      }
    }
  }

  let matches_option = checking && nominal_enum_expression_name(&value_form, ctx.scope_types).as_deref() == Some("Option");
  xs.push(value_form);

  // Collect matched tags for exhaustiveness checking
  let mut matched_tags: Vec<Arc<str>> = vec![];
  let mut has_wildcard = false;
  // Each arm starts from the same incoming evidence. Effects from one arm
  // must reach the continuation, but must not change a mutually exclusive arm.
  let mut joined_scope_types = ctx.scope_types.clone();

  // Iterate branch pairs: each arg after value is (pattern body)
  for branch_idx in 1..args.len() {
    let branch = &args[branch_idx];
    let pair = match branch {
      Calcit::List(pair_xs) if pair_xs.len() == 2 => pair_xs,
      other => {
        return Err(
          CalcitErr::use_msg_stack_location(
            CalcitErrKind::Syntax,
            format!("match branch expected a 2-element list (pattern body), got: {other}"),
            ctx.call_stack,
            other.get_location(),
          )
          .with_code("E_MATCH_BRANCH_SHAPE"),
        );
      }
    };
    let pattern = &pair[0];
    let body = &pair[1];

    match pattern {
      // Wildcard: `_`
      Calcit::Symbol { sym, .. } if sym.as_ref() == "_" => {
        has_wildcard = true;
        let mut body_types = ctx.scope_types.clone();
        let processed_body = phase.process_expected(
          body,
          PreprocessContext::new(ctx.scope_defs, &mut body_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack),
          expected.clone(),
        )?;
        propagate_scope_widening(&mut joined_scope_types, &body_types, &ScopeTypes::new(), None);
        xs.push(Calcit::from(CalcitList::from(&[pattern.to_owned(), processed_body])));
      }
      // Tag pattern: (:tag binding1 binding2 ...)
      Calcit::List(pat_xs) if !pat_xs.is_empty() => {
        let pat_tag = match &pat_xs[0] {
          Calcit::Tag(t) => t.ref_str(),
          other => {
            return Err(
              CalcitErr::use_msg_stack_location(
                CalcitErrKind::Syntax,
                format!("match pattern expected a tag as first element, got: {other}"),
                ctx.call_stack,
                other.get_location(),
              )
              .with_code("E_MATCH_PATTERN_SHAPE"),
            );
          }
        };

        // Validate variant exists in enum and check arity
        if checking && let Some(enum_def) = enum_def {
          if let Some(variant) = enum_def.find_variant_by_name(pat_tag) {
            let expected_arity = variant.arity();
            let actual_arity = pat_xs.len() - 1;
            if expected_arity != actual_arity {
              gen_check_warning_code(
                format!(
                  "[Error] match: variant `{}::{}` expects {} payload(s), but pattern binds {}, at {}/{}",
                  enum_def.name(),
                  pat_tag,
                  expected_arity,
                  actual_arity,
                  ctx.file_ns,
                  ctx.call_stack.0.first().map(|f| f.def.as_ref()).unwrap_or("?")
                ),
                "E_MATCH_PAYLOAD_ARITY",
                ctx.file_ns,
                ctx.check_warnings,
              );
            }
          } else {
            let available: Vec<&str> = enum_def.variants().iter().map(|v| v.tag.ref_str()).collect();
            gen_check_warning_code(
              format!(
                "[Error] match: enum `{}` has no variant `:{pat_tag}`. Available: [{}], at {}/{}",
                enum_def.name(),
                available.join(", "),
                ctx.file_ns,
                ctx.call_stack.0.first().map(|f| f.def.as_ref()).unwrap_or("?")
              ),
              "E_ENUM_TAG_UNKNOWN",
              ctx.file_ns,
              ctx.check_warnings,
            );
          }
        }

        matched_tags.push(Arc::from(pat_tag));
        if matches_option && pat_tag == "none" && matches!(body, Calcit::Nil) {
          warn_on_option_none_branch_erased_to_nil(&pat_xs[0], &xs[1], ctx.file_ns, ctx.call_stack);
        }

        // Create scope with bindings for the body
        let mut body_defs = ctx.scope_defs.to_owned();
        let mut body_types = ctx.scope_types.clone();
        let mut processed_pattern: Vec<Calcit> = vec![pat_xs[0].to_owned()]; // Keep the tag

        for (bind_idx, binding) in pat_xs.iter().skip(1).enumerate() {
          match binding {
            Calcit::Symbol { sym, info, location } => {
              let is_ignored = sym.as_ref() == "_";
              if !is_ignored {
                body_defs.insert(sym.to_owned());
              }

              // Infer payload type from enum variant definition
              let payload_type = enum_def
                .and_then(|e| e.find_variant_by_name(pat_tag))
                .and_then(|v| v.payload_types().get(bind_idx).cloned())
                .map(|payload| resolve_enum_payload_type(enum_def.expect("variant belongs to the matched enum"), payload))
                .map(|payload| payload.substitute_type_vars(&enum_bindings))
                .map(|payload| resolve_local_type_refs_for_body(payload, &body_types))
                .unwrap_or_else(|| crate::calcit::DYNAMIC_TYPE.clone());

              let local = Calcit::Local(CalcitLocal {
                idx: CalcitLocal::track_sym(sym),
                sym: sym.to_owned(),
                info: Arc::new(CalcitSymbolInfo {
                  at_ns: info.at_ns.to_owned(),
                  at_def: info.at_def.to_owned(),
                }),
                location: location.to_owned(),
                type_info: payload_type.clone(),
              });

              if !is_ignored {
                body_types.insert(sym.to_owned(), payload_type.clone());
                if !type_inference::is_statically_coherent_nominal_type(&payload_type) {
                  body_types.mark_incomplete_impls(sym.to_owned());
                }
              }
              processed_pattern.push(local);
            }
            other => {
              return Err(
                CalcitErr::use_msg_stack_location(
                  CalcitErrKind::Syntax,
                  format!("match pattern binding expected a symbol, got: {other}"),
                  ctx.call_stack,
                  other.get_location(),
                )
                .with_code("E_MATCH_PATTERN_SHAPE"),
              );
            }
          }
        }

        let mut payload_contracts = explicit_open::ExplicitOpenScope::new();
        for binding in processed_pattern.iter().skip(1) {
          let open =
            explicitly_open_match && matches!(binding, Calcit::Local(local) if contains_dynamic_type(local.type_info.as_ref()));
          payload_contracts.bind(binding, open);
        }
        let processed_body = phase.process_expected(
          body,
          PreprocessContext::new(&body_defs, &mut body_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack),
          expected.clone(),
        )?;
        // Payload names are branch-local, even when they shadow outer names.
        for binding in processed_pattern.iter().skip(1) {
          if let Calcit::Local(local) = binding
            && local.sym.as_ref() != "_"
          {
            body_types.remove(&local.sym);
          }
        }
        propagate_scope_widening(&mut joined_scope_types, &body_types, &ScopeTypes::new(), None);
        xs.push(Calcit::from(CalcitList::from(&[
          Calcit::from(CalcitList::from(processed_pattern.as_slice())),
          processed_body,
        ])));
      }
      other => {
        return Err(
          CalcitErr::use_msg_stack_location(
            CalcitErrKind::Syntax,
            format!("match pattern expected (:tag ...) or _, got: {other}"),
            ctx.call_stack,
            other.get_location(),
          )
          .with_code("E_MATCH_PATTERN_SHAPE"),
        );
      }
    }
  }

  *ctx.scope_types = joined_scope_types;
  if let MacroSourcePhase::Prepare(constraints) = &mut phase {
    let branch_types = type_inference::match_branch_types(&CalcitList::from(xs.as_slice()), ctx.scope_types);
    constraints.join_branches(branch_types, ctx)?;
  }

  // Exhaustiveness checking
  if checking
    && let Some(enum_def) = enum_def
    && !has_wildcard
  {
    let all_variants: BTreeSet<&str> = enum_def.variants().iter().map(|v| v.tag.ref_str()).collect();
    let covered: BTreeSet<&str> = matched_tags.iter().map(|t| t.as_ref()).collect();
    let missing: Vec<&str> = all_variants.difference(&covered).copied().collect();

    if !missing.is_empty() {
      gen_check_warning_code(
        format!(
          "[Error] match on `{}` is not exhaustive. Missing variant(s): [{}], at {}/{}",
          enum_def.name(),
          missing.iter().map(|t| format!(":{t}")).collect::<Vec<_>>().join(", "),
          ctx.file_ns,
          ctx.call_stack.0.first().map(|f| f.def.as_ref()).unwrap_or("?")
        ),
        "E_MATCH_NOT_EXHAUSTIVE",
        ctx.file_ns,
        ctx.check_warnings,
      );
    }
  }

  if let Some(enum_def) = enum_def
    && let Some(table) = build_indexed_match_table(enum_def, &xs[2..])
  {
    return Ok(Calcit::from(CalcitList::Vector(vec![
      xs[0].to_owned(),
      xs[1].to_owned(),
      Calcit::EnumDef(Arc::new(enum_def.to_owned())),
      table,
    ])));
  }

  Ok(Calcit::List(Arc::from(CalcitList::Vector(xs))))
}
