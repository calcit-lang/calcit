use super::super::*;
use super::type_syntax::{
  desugar_compact_type_form, qualify_assert_type_form, reject_legacy_type_forms, resolve_advisory_location,
  should_emit_legacy_syntax_advisory, warn_legacy_fn_hint_payload, warn_legacy_fn_type_form,
};

/// A source `fn-type` (or legacy `hint-fn`) form, which annotates the function rather than returning a value.
pub(in super::super) fn is_source_hint_form(form: &Calcit) -> bool {
  matches!(form, Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if CalcitSyntax::is_fn_type_head(sym.as_ref()))
    || matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _))))
}

pub fn preprocess_hint_fn(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let mut legacy_clauses: BTreeSet<&str> = BTreeSet::new();
  let mut error_location: Option<NodeLocation> = None;

  for item in args {
    let Calcit::List(inner) = item else {
      continue;
    };
    let Some(head) = inner.first() else {
      continue;
    };

    if let Some(name) = extract_hint_fn_legacy_clause_name(head) {
      legacy_clauses.insert(name);
      if error_location.is_none() {
        error_location = item.get_location();
      }
    }
  }

  if !legacy_clauses.is_empty() {
    let clauses = legacy_clauses.into_iter().collect::<Vec<_>>().join(", ");
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Syntax,
        format!("legacy fn-type clauses are no longer supported ({clauses}); use `fn-type $ Fn …` instead"),
        ctx.call_stack,
        error_location,
      )
      .with_code("E_SYNTAX"),
    );
  }
  if args.len() == 2 {
    // The two-argument `(hint-fn f schema)` form was removed in 0.32.0 (#2378).
    let target = args.first().expect("two-argument hint has a target");
    let message = match target {
      Calcit::Symbol { sym, .. } => format!(
        "two-argument `fn-type {sym} schema` was removed in 0.32.0; move the type into the body of the function that defines `{sym}`, as `fn-type $ Fn …`"
      ),
      _ => "two-argument `fn-type target schema` was removed in 0.32.0; write `fn-type $ Fn …` inside the body of the function it describes, and pass that function directly".to_owned(),
    };
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Syntax,
      message,
      "E_LEGACY_SYNTAX",
      ctx.call_stack,
      target.get_location(),
    ));
  }
  if args.len() != 1 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!(
          "fn-type expects one function type such as `fn-type $ Fn Number (-> String)`; got {} arguments",
          args.len()
        ),
        ctx.call_stack,
        args.first().and_then(Calcit::get_location),
      )
      .with_code("E_ARITY"),
    );
  }

  // Preserve hint-fn for JS codegen or other metadata needs.
  let mut ys = vec![Calcit::Syntax(head.to_owned(), Arc::from(head_ns))];
  for a in args {
    warn_legacy_fn_hint_payload(a, "fn-type", head_ns, ctx);
    reject_legacy_type_forms(
      a,
      "fn-type",
      ctx.file_ns,
      ctx.call_stack,
      a.get_location().or_else(|| ctx.call_location.clone()),
    )?;
    ys.push(a.to_owned());
  }

  // The hint is metadata injected into a function body and has no target to refine.
  let lexical_generics = ctx.scope_types.generic_names();
  let hint_form = Calcit::from(ys.clone());
  let resolved_fn_hint = crate::calcit::with_type_annotation_warning_context(format!("{}/fn-type", ctx.file_ns), || {
    CalcitTypeAnnotation::extract_fn_annotation_from_hint_form_in_scope(&hint_form, &lexical_generics)
  });
  if resolved_fn_hint.is_none() {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Syntax,
        "fn-type expects a function type: use `fn-type $ Fn Number (-> String)` (or `fn-type Async`) in a function body; do not use fn-type as a callback wrapper",
        ctx.call_stack,
        args.get(args.len() - 1).and_then(Calcit::get_location),
      )
      .with_code("E_SYNTAX"),
    );
  }
  Ok(hint_form)
}

pub(in super::super) fn preprocess_assert_type_with_obligation(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
  retained: Option<source_replay::Assertion>,
) -> Result<Calcit, CalcitErr> {
  if args.len() != 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected an expression and a type expression, got {}", args.len()),
        ctx.call_stack,
        args.first().and_then(|node| node.get_location()),
      )
      .with_code("E_ARITY"),
    );
  }

  let target_raw = args.get(0).unwrap();
  let raw_type_form = args.get(1).unwrap();
  warn_legacy_fn_type_form(raw_type_form, "assert-type", head_ns, ctx, Some(target_raw));
  reject_legacy_type_forms(
    raw_type_form,
    "assert-type",
    ctx.file_ns,
    ctx.call_stack,
    raw_type_form.get_location().or_else(|| ctx.call_location.clone()),
  )?;
  let type_form = &desugar_compact_type_form(raw_type_form, ctx)?;

  // The type position may refer directly to a Struct/Enum definition. Resolve
  // only an unquoted symbol here: a quoted symbol remains a TypeVar or an
  // explicit nominal TypeRef, while `assert-type value Store` can use the
  // definition value itself without redundant quote syntax. The target must
  // resolve to a concrete StructDef/EnumDef; visible function or value names
  // are kept as-is instead of being parsed as resolved types.
  let asserted_type_form = match type_form {
    Calcit::Symbol { sym, info, .. } if !sym.starts_with('\'') => {
      let is_nominal_def = |ns: &str, def: &str| {
        program::lookup_def_code(ns, def).is_some_and(|code| crate::calcit::type_annotation::code_resolves_to_nominal_type_def(&code))
      };
      // `alias/Task` names the definition through an `:as` import, as it does
      // in a schema and in `hint-fn` (#2682).
      let nominal_target = runner::parse_ns_def(sym)
        .and_then(|(ns, def)| {
          if is_nominal_def(&ns, &def) {
            Some((ns, def))
          } else if program::has_def_code(&ns, &def) {
            // A real `ns/def` that is not nominal (a union, a schema alias)
            // keeps its own identity; an alias must not shadow it.
            None
          } else {
            program::lookup_ns_target_in_import(&info.at_ns, &ns)
              .filter(|target| is_nominal_def(target, &def))
              .map(|_| (ns, def))
          }
        })
        .or_else(|| {
          if program::lookup_def_code(&info.at_ns, sym)
            .is_some_and(|code| crate::calcit::type_annotation::code_resolves_to_nominal_type_def(&code))
          {
            Some((info.at_ns.clone(), sym.clone()))
          } else {
            program::lookup_def_target_in_import(&info.at_ns, sym)
              .filter(|ns| {
                program::lookup_def_code(ns, sym)
                  .is_some_and(|code| crate::calcit::type_annotation::code_resolves_to_nominal_type_def(&code))
              })
              .map(|ns| (ns, sym.clone()))
          }
        });
      if nominal_target.is_some() {
        preprocess_expr(
          type_form,
          ctx.scope_defs,
          ctx.scope_types,
          ctx.file_ns,
          ctx.check_warnings,
          ctx.call_stack,
        )?
      } else {
        qualify_assert_type_form(type_form, ctx.file_ns, ctx.scope_types)
      }
    }
    _ => qualify_assert_type_form(type_form, ctx.file_ns, ctx.scope_types),
  };

  let lexical_generics = ctx.scope_types.generic_names();
  let asserted_type = resolve_type_form_in_scope(type_form, &asserted_type_form, &lexical_generics, ctx.scope_types);
  let assertion_location = args
    .get(1)
    .and_then(|form| form.get_location())
    .or_else(|| find_preferred_macro_location(ctx.call_stack));

  let expanded_absence =
    resolve_type_value(target_raw, &ScopeTypes::new()).is_some_and(|annotation| type_inference::has_inferred_empty_slot(&annotation));
  let absence_obligation = retained.as_ref().is_some_and(|assertion| assertion.required) || expanded_absence;
  // Only expanded core carries stale inline evidence. Original source must
  // keep its identity so macros inside the assertion still evaluate once.
  let refreshed_target = if expanded_absence {
    body_for_parameter_recheck(target_raw)
  } else {
    target_raw.clone()
  };
  // Push expected types top-down into `assert-type` / `the` targets so
  // collection literals, constructors, bare enum tags, and inline `fn`
  // callbacks are typed bidirectionally.
  let outer_expected = tail_context::peek_for_current();
  let target_is_lambda = matches!(
    target_raw,
    Calcit::List(items) if matches!(
      items.first(),
      Some(Calcit::Syntax(CalcitSyntax::Defn, _))
    ) || matches!(
      items.first(),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "fn"
    ) || matches!(
      items.first(),
      Some(Calcit::Import(imp)) if imp.ns.as_ref() == calcit::CORE_NS && imp.def.as_ref() == "fn"
    )
  );
  if target_is_lambda && let Some(written_fn) = asserted_type.resolve_to_nonoptional_fn() {
    let target_loc = target_raw.get_location();
    let the_site = find_preferred_macro_location(ctx.call_stack)
      .map(|mut loc| {
        if loc.coord.last() == Some(&0) && loc.coord.len() > 1 {
          let mut parent = (*loc.coord).clone();
          parent.pop();
          loc.coord = Arc::new(parent);
        }
        loc
      })
      .filter(|loc| {
        // Ensure this `assert-type` is the direct expansion of `(the Type (fn ...))`
        // (where `target_raw` sits at child index 2 of `loc.coord`), not a nested
        // hand-written `assert-type` inside an enclosing `the` wrapper.
        target_loc.as_ref().is_none_or(|tloc| {
          tloc.ns == loc.ns
            && tloc.def == loc.def
            && tloc.coord.len() == loc.coord.len() + 1
            && tloc.coord.starts_with(loc.coord.as_ref())
            && tloc.coord.last() == Some(&2)
        })
      });
    redundant_hint::record_if_redundant_the_fn(&written_fn, outer_expected.as_ref(), the_site.as_ref(), ctx.file_ns);
  }
  let target_form = {
    let callback_ctx = asserted_type.resolve_to_nonoptional_fn().map(|signature| {
      let signature = if signature.generics.is_empty() {
        signature
      } else {
        Arc::new(signature.with_lexical_binders())
      };
      // `signature.generics` are this lambda's own rigid lexical binders (bound via
      // `bind_function_generics` in `resolve_effective_fn_contract`), not unresolved
      // output inference slots owned by an outer callee.
      ExpectedFunctionContext {
        signature,
        member_inputs: true,
        immediate: false,
        callee_owned_generics: Arc::from([]),
        offered_return: None,
        check_return: true,
        redundant_hint: RedundantHintContext::SameAsExpected,
      }
    });
    let expected = (!matches!(asserted_type.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never)).then(|| {
      tail_context::Expected {
        annotation: asserted_type.clone(),
        position: "type annotation".into(),
        location: assertion_location.clone(),
        callback: callback_ctx.map(Arc::new),
      }
    });
    let _offered = tail_context::TailScope::offer(expected);
    preprocess_expr(
      &refreshed_target,
      ctx.scope_defs,
      ctx.scope_types,
      ctx.file_ns,
      ctx.check_warnings,
      ctx.call_stack,
    )?
  };

  let asserted_target = target_form;
  let assertion_owner = assertion_location
    .as_ref()
    .map_or_else(|| ctx.file_ns.to_owned(), |location| format!("{}/{}", location.ns, location.def));
  validate_annotation_types(
    &assertion_owner,
    "assert-type",
    &asserted_type,
    ctx.file_ns,
    ctx.scope_types,
    ctx.call_stack,
    assertion_location,
  )?;
  ensure_annotation_slot_representatives(ctx.file_ns, &asserted_type, ctx.check_warnings, ctx.call_stack)?;
  let current_type = resolve_type_value(&asserted_target, ctx.scope_types).or_else(|| match &asserted_target {
    Calcit::Local(local) => Some(local.type_info.clone()),
    _ => None,
  });
  if current_type
    .as_ref()
    .is_some_and(|annotation| type_inference::has_inferred_empty_slot(annotation))
    && let Some(retained) = &retained
  {
    // A proof made on an empty input remains an obligation after refinement.
    // Remember only the source contract, not an obsolete inferred type.
    retained.retain_required();
  }
  // Contradictory evidence is invalid for every expression, not just a local.
  // Open boundaries still require their separate migration policy; this check
  // neither manufactures proof nor changes their existing behavior.
  let mut assertion_proof = current_type.as_ref().map(|actual| {
    let mut bindings = HashMap::new();
    let proof = actual.prove_with_bindings(asserted_type.as_ref(), &mut bindings);
    // An assertion checks a lexical contract; unlike a call, it cannot
    // instantiate the surrounding function's generic variables.
    if proof.is_proven() && !bindings.is_empty() {
      TypeProof::NeedsBoundary(crate::calcit::type_annotation::TypeBoundaryReason::UnboundTypeVariable)
    } else {
      proof
    }
  });
  if !assertion_proof.is_some_and(TypeProof::is_proven)
    && type_checking::expression_is_proven_for(&asserted_target, &asserted_type, ctx.scope_types, false)
  {
    assertion_proof = Some(TypeProof::Proven);
  }
  // A number literal in range is its own evidence for a numeric refinement.
  if !assertion_proof.is_some_and(TypeProof::is_proven)
    && matches!(
      (&asserted_target, asserted_type.as_ref()),
      (Calcit::Number(value), CalcitTypeAnnotation::Numeric(refinement)) if refinement.accepts(*value)
    )
  {
    assertion_proof = Some(TypeProof::Proven);
  }
  // Restating the exact type the target already has needs no further proof.
  if !assertion_proof.is_some_and(TypeProof::is_proven)
    && current_type.as_ref().is_some_and(|current| {
      // Generic binders are fresh per signature, so compare the rendered form.
      current.as_ref() == asserted_type.as_ref()
        || match (current.as_ref(), asserted_type.as_ref()) {
          // The brief form omits these fields, so they are compared directly.
          (CalcitTypeAnnotation::Fn(current_fn), CalcitTypeAnnotation::Fn(asserted_fn)) => {
            current_fn.fn_kind == asserted_fn.fn_kind
              && current_fn.features == asserted_fn.features
              && current_fn.runtime_arity == asserted_fn.runtime_arity
              && current.to_brief_string() == asserted_type.to_brief_string()
          }
          _ => false,
        }
    })
  {
    assertion_proof = Some(TypeProof::Proven);
  }
  if !assertion_proof.is_some_and(TypeProof::is_proven)
    && is_valid_encode_map_as_codec_assertion(&asserted_target, current_type.as_deref(), asserted_type.as_ref())
  {
    assertion_proof = Some(TypeProof::Proven);
  }
  if !matches!(
    asserted_type.as_ref(),
    CalcitTypeAnnotation::Unit | CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Nullable(_)
  ) {
    check_value_position_nil_branch(
      &asserted_target,
      "assert-type",
      NilBranchPolicy::RejectAll,
      ctx.scope_types,
      ctx.file_ns,
      ctx.call_stack,
      None,
    )?;
  }
  if let Some(current_type) = &current_type
    && assertion_proof.is_some_and(TypeProof::is_mismatch)
  {
    let target_description = match &asserted_target {
      Calcit::Local(local) => format!("local `{}`", local.sym),
      _ => format!("expression `{target_raw}`"),
    };
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "assert-type cannot prove {target_description}: expected `{}`, got `{}`; correct the assertion or use a checked decoder at the data boundary",
        asserted_type.to_brief_string(),
        current_type.to_brief_string(),
      ),
      "E_ASSERT_TYPE_MISMATCH",
      ctx.call_stack,
      target_raw.get_location().or_else(|| type_form.get_location()),
    ));
  }
  // Audit before the local scope update: an assertion cannot provide its own
  // input evidence, and a second assertion must not hide the first boundary.
  if (absence_obligation || REQUIRE_ASSERTION_PROOF.with(Cell::get)) && !assertion_proof.is_some_and(TypeProof::is_proven) {
    let actual = current_type
      .as_ref()
      .map(|annotation| annotation.to_brief_string())
      .unwrap_or_else(|| "unknown".to_owned());
    return Err(proof_provenance::attach(
      CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "assert-type lacks independent input proof: expected `{}`, got `{actual}`; use a checked decoder at the data boundary, not another assertion",
          asserted_type.to_brief_string(),
        ),
        "E_ASSERT_TYPE_UNPROVEN",
        ctx.call_stack,
        target_raw.get_location().or_else(|| type_form.get_location()),
      ),
      &asserted_target,
      ctx.scope_types,
    ));
  }
  if let Calcit::Local(local) = &asserted_target {
    let current_type = current_type.expect("local assertion has inline type evidence");
    let retain_assertion = type_inference::has_inferred_empty_slot(&current_type);
    let preserves_narrower_local = current_type.as_ref().is_compatible_with(asserted_type.as_ref())
      && annotation_dynamic_weight(current_type.as_ref()) < annotation_dynamic_weight(asserted_type.as_ref());
    let preserve_widened_value = preserves_narrower_local
      && assertion_proof.is_some_and(TypeProof::is_proven)
      && args.get(1).is_some_and(is_explicit_dynamic_type_form);
    let scope_type_entry = if preserves_narrower_local { current_type } else { asserted_type };
    ctx.scope_types.annotate(local.sym.to_owned(), scope_type_entry.clone());

    let mut typed_local = local.to_owned();
    typed_local.type_info = scope_type_entry;

    if retain_assertion || preserve_widened_value {
      // Absence or explicit proven widening keeps the declared `assert-type`
      // wrapper in value position (for example, initializing a widened `loop`
      // accumulator from a narrower generic local) without erasing the local's
      // own narrower type in its surrounding lexical scope (#2984).
      return Ok(Calcit::from(vec![
        Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
        asserted_target,
        asserted_type_form,
      ]));
    }
    return Ok(Calcit::Local(typed_local));
  }

  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    asserted_target,
    asserted_type_form,
  ]))
}

/// Bare broad forms such as `:list` / `List` assert only the outer family and
/// must not widen an inferred container element type like `List<Number>` (#26064).
/// Parameterized forms (`(List Dynamic)`) and explicit `Dynamic` intentionally widen.
pub(in super::super) fn is_explicit_dynamic_type_form(form: &Calcit) -> bool {
  match form {
    Calcit::List(items) => {
      if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _))) {
        return items.get(1).is_some_and(is_explicit_dynamic_type_form);
      }
      true
    }
    Calcit::CirruQuote(Cirru::List(items)) => {
      if matches!(items.first(), Some(Cirru::Leaf(head)) if head.as_ref() == "quote") {
        return matches!(items.get(1), Some(Cirru::List(_)))
          || matches!(items.get(1), Some(Cirru::Leaf(name)) if matches!(name.trim_start_matches('\''), "Dynamic" | ":dynamic"));
      }
      true
    }
    Calcit::Symbol { sym, .. } | Calcit::CirruQuote(Cirru::Leaf(sym)) => {
      matches!(sym.trim_start_matches('\''), "Dynamic" | ":dynamic")
    }
    Calcit::Tag(tag) => tag.ref_str() == "dynamic",
    _ => false,
  }
}

pub fn preprocess_unsafe_coerce(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if args.len() != 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected a value and a type expression, got {}", args.len()),
        ctx.call_stack,
        args.first().and_then(|node| node.get_location()),
      )
      .with_code("E_ARITY"),
    );
  }

  super::super::static_core::check_unsafe_coerce(
    head_ns,
    ctx.file_ns,
    &super::super::current_compiling_def_name(ctx.file_ns),
    args.first().and_then(Calcit::get_location),
    ctx.call_stack,
  )?;

  if strict_types_enabled()
    && should_emit_project_source_lint(ctx.file_ns)
    && ctx.file_ns != calcit::CORE_NS
    // Syntax emitted by a trusted core macro keeps the namespace of the
    // macro's source. The surrounding definition can still be a generated
    // project test, so use this provenance instead of granting `gen%` an FFI
    // capability or exempting generated definitions wholesale.
    && head_ns != calcit::CORE_NS
    && !current_function_has_js_ffi_feature()
    && !current_function_has_erased_cache_feature()
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      "`unsafe-coerce` is outside a lexical `:js-ffi` or `:erased-cache` boundary; `calcit edit ffi` only changes CodeEntry export metadata and does not grant this permission. Move the host assertion into a small adapter with a structured `Fn` schema, then use `calcit edit schema '<namespace>/<definition>' --add-feature js-ffi`; validate or convert the host value there and return typed Calcit data. For a value restored from a type-erased Calcit cache (such as a memo table), use `--add-feature erased-cache` on the small restoring adapter instead",
      "E_UNSCOPED_UNSAFE_COERCE",
      ctx.call_stack,
      args.first().and_then(Calcit::get_location),
    ));
  }

  let raw_target = args.first().expect("validated unsafe-coerce target");
  let target_form = preprocess_expr(
    raw_target,
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;

  let raw_type_form = args.get(1).expect("declared unsafe-coerce type");
  warn_legacy_fn_type_form(raw_type_form, "unsafe-coerce", head_ns, ctx, Some(raw_target));
  reject_legacy_type_forms(
    raw_type_form,
    "unsafe-coerce",
    ctx.file_ns,
    ctx.call_stack,
    raw_type_form.get_location().or_else(|| ctx.call_location.clone()),
  )?;
  let desugared_type = desugar_compact_type_form(raw_type_form, ctx)?;
  let coerced_type = resolve_local_type_refs_for_body(
    CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&desugared_type, &ctx.scope_types.generic_names()),
    ctx.scope_types,
  );
  object_safety::reject_non_object_safe_dyn_traits(
    ctx.file_ns,
    "unsafe-coerce",
    &coerced_type,
    ctx.file_ns,
    Some(ctx.scope_types),
    ctx.call_stack,
    args.get(1).and_then(Calcit::get_location),
  )?;
  warn_js_host_unsafe_coerce(&target_form, &coerced_type, raw_target, raw_type_form, head_ns, ctx);

  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    target_form,
    desugared_type,
  ]))
}

fn js_host_source_label(processed_target: &Calcit) -> Option<String> {
  match processed_target {
    Calcit::RawCode(crate::calcit::RawCodeType::Js, name) => Some(format!("js/{name}")),
    Calcit::Symbol { sym, .. } if sym.starts_with("js/") => Some(sym.to_string()),
    Calcit::Import(import)
      if matches!(import.info.as_ref(), crate::calcit::ImportInfo::JsDefault { .. })
        || import.ns.as_ref() == "js"
        || import.ns.starts_with(['|', '"']) =>
    {
      match import.info.as_ref() {
        crate::calcit::ImportInfo::JsDefault { alias, .. } => Some(alias.to_string()),
        crate::calcit::ImportInfo::NsAs { alias, .. } => Some(format!("{alias}/{}", import.def)),
        _ => Some(format!("{}/{}", import.ns, import.def)),
      }
    }
    _ => None,
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum JsCoerceMigrationTarget {
  /// Target resolves to bare `JsObject` (including `JsNullish JsObject` and
  /// `deftype` aliases expanding to it). `js-cast` rejects bare `JsObject`
  /// with `E_JS_FFI_CONTRACT`, so advise declaring an `:external-object` trait
  /// or narrowing via `JsValue`.
  BareJsObject,
  /// Target is already a declared `:external-object` trait (or host value type)
  /// or `Fn` signature, where `js-cast` at a `:features :js-ffi` boundary applies.
  DirectJsCast,
}

fn classify_js_coerce_migration_target(ty: &CalcitTypeAnnotation, file_ns: &str) -> Option<JsCoerceMigrationTarget> {
  fn inner(ty: &CalcitTypeAnnotation, file_ns: &str, depth: usize) -> Option<JsCoerceMigrationTarget> {
    if depth > 8 {
      return None;
    }
    let resolved = resolve_program_trait_refs_for_body(resolve_namespace_type_refs_for_body(Arc::new(ty.clone()), file_ns));
    let expanded = CalcitTypeAnnotation::expand_schema_alias(&resolved);
    let resolved_expanded = resolve_program_trait_refs_for_body(resolve_namespace_type_refs_for_body(expanded, file_ns));
    match resolved_expanded.as_ref() {
      CalcitTypeAnnotation::JsObject => Some(JsCoerceMigrationTarget::BareJsObject),
      CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => Some(JsCoerceMigrationTarget::DirectJsCast),
      CalcitTypeAnnotation::Nullable(wrapped) => inner(wrapped.as_ref(), file_ns, depth + 1),
      other if is_host_value_type(other) => Some(JsCoerceMigrationTarget::DirectJsCast),
      _ => None,
    }
  }
  inner(ty, file_ns, 0)
}

fn warn_js_host_unsafe_coerce(
  processed_target: &Calcit,
  coerced_type: &CalcitTypeAnnotation,
  raw_target: &Calcit,
  raw_type_form: &Calcit,
  head_ns: &str,
  ctx: &PreprocessContext,
) {
  if !should_emit_legacy_syntax_advisory(head_ns, ctx.file_ns) {
    return;
  }
  let Some(source_label) = js_host_source_label(processed_target) else {
    return;
  };
  let Some(target_kind) = classify_js_coerce_migration_target(coerced_type, ctx.file_ns) else {
    return;
  };
  let location = resolve_advisory_location(ctx.file_ns, Some(raw_target), Some(raw_type_form), ctx);
  let message = match target_kind {
    JsCoerceMigrationTarget::BareJsObject => format!(
      "`unsafe-coerce` on JS host binding `{source_label}` targeting `{}` is legacy; `js-cast` rejects bare `JsObject`, so declare an `:external-object` trait (`deftrait ... :ffi {{:kind :external-object ...}}` or `defexternal`) and use `js-cast` / `try-js-cast` to that trait at a `:features :js-ffi` boundary, or narrow via `JsValue` (`js-value:as-*`)",
      coerced_type.to_brief_string()
    ),
    JsCoerceMigrationTarget::DirectJsCast => format!(
      "`unsafe-coerce` on JS host binding `{source_label}` targeting `{}` is legacy; use `js-cast` at a `:features :js-ffi` boundary instead",
      coerced_type.to_brief_string()
    ),
  };
  push_advisory(LocatedWarning::new_with_detail(
    message,
    location,
    Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING.to_owned()),
    None,
  ));
}

fn is_core_edn_value_annotation(ty: &CalcitTypeAnnotation) -> bool {
  match ty {
    CalcitTypeAnnotation::TypeRef(name, args) if args.is_empty() => {
      matches!(name.as_ref(), "EdnValue" | "calcit.core/EdnValue")
    }
    CalcitTypeAnnotation::EnumDef(def) => def.name().ref_str() == "EdnValue",
    _ => false,
  }
}

/// `assert-type (encode-map-as v T) OutType` selects the monomorphized wire output
/// representation in Perceus WASM codecs (`EdnValue`, or `Map<Tag|String, EdnValue|V>`
/// for Struct-encoded maps). Keep unrelated targets (e.g. `Number`) rejected.
fn is_valid_encode_map_as_codec_assertion(
  asserted_target: &Calcit,
  current_type: Option<&CalcitTypeAnnotation>,
  asserted_type: &CalcitTypeAnnotation,
) -> bool {
  let Calcit::List(xs) = asserted_target else {
    return false;
  };
  if !matches!(xs.first(), Some(Calcit::Syntax(CalcitSyntax::EncodeMapAs, _))) {
    return false;
  }
  let Some(graph) = xs.get(3).and_then(calcit::data_shape::DataShapeGraph::from_calcit_handle) else {
    return false;
  };
  let graph_is_closed = !graph
    .nodes
    .iter()
    .any(|node| matches!(node, calcit::data_shape::DataShapeNode::Dynamic));
  if !graph_is_closed {
    return false;
  }
  if is_core_edn_value_annotation(asserted_type) {
    return true;
  }
  matches!(
    (current_type, asserted_type),
    (
      Some(CalcitTypeAnnotation::Map(cur_k, cur_v)),
      CalcitTypeAnnotation::Map(exp_k, exp_v),
    ) if matches!(cur_k.as_ref(), CalcitTypeAnnotation::Tag)
      && matches!(exp_k.as_ref(), CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::String)
      && (exp_v.as_ref() == cur_v.as_ref() || is_core_edn_value_annotation(exp_v.as_ref()))
  )
}
