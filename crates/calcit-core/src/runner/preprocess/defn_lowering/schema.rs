//! Function schema lookup, body `hint-fn` validation, embedded JS FFI fast path,
//! and contextual callback contract resolution for `defn` lowering.

use super::super::*;
use super::params::{has_valid_wasm_import_body, strict_macro_body_parameter_types, validate_annotation_types};

pub(super) fn is_generated_fn_hint(form: &Calcit) -> bool {
  matches!(
    form,
    Calcit::List(items) if matches!(items.call_kind(), CalcitCallKind::GeneratedFnHint | CalcitCallKind::TypedFnHint(_, true))
  )
}

/// Extracted and validated body `hint-fn` metadata.
pub(super) struct BodyFnHint {
  pub(super) signature: Option<Arc<CalcitFnTypeAnnotation>>,
  pub(super) source: Option<Calcit>,
  pub(super) location: Option<NodeLocation>,
}

/// Extract at most one source-written (or fallback generated) body `hint-fn`
/// from `args` and validate its codec shape, type names, and slot representatives.
#[allow(clippy::too_many_arguments)]
pub(super) fn extract_and_validate_body_fn_hint(
  head: &CalcitSyntax,
  def_name: &str,
  args: &CalcitList,
  def_schema: &CalcitTypeAnnotation,
  body_types: &ScopeTypes,
  lexical_generics: &[Arc<str>],
  definition_location: &NodeLocation,
  ctx: &PreprocessContext,
) -> Result<BodyFnHint, CalcitErr> {
  if matches!(head, CalcitSyntax::DefWasmImport) && !has_valid_wasm_import_body(args) {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Syntax,
        "defwasm-import expects exactly two literal strings for the WASM module and field name",
        ctx.call_stack,
        Some(definition_location.clone()),
      )
      .with_code("E_SYNTAX"),
    );
  }
  let hint_signature = |form: &Calcit| {
    let annotation = CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form_in_scope(form, lexical_generics)?;
    let annotation = resolve_local_type_refs_for_body(annotation, body_types);
    match annotation.as_ref() {
      CalcitTypeAnnotation::Fn(signature) => Some((
        form.clone(),
        if matches!(def_schema, CalcitTypeAnnotation::Fn(_)) {
          signature.clone()
        } else {
          Arc::new(signature.with_lexical_binders())
        },
      )),
      _ => None,
    }
  };
  // Lowering appends a proven signature for replay; it is not a second
  // source declaration. Prefer the original hint, retaining that derived
  // signature only when the function has no source-written declaration.
  let mut body_fn_hints = args
    .iter()
    .skip(2)
    .filter(|form| !is_generated_fn_hint(form))
    .filter_map(hint_signature);
  // Keep a precise source-written hint coordinate when it belongs to the
  // caller. A hint originating in a macro definition belongs at its call.
  let hint_location = |source: Option<&Calcit>| {
    let original = source
      .and_then(|source| match source {
        Calcit::List(items) => derive_list_call_expr_location(items),
        _ => source.get_location(),
      })
      .unwrap_or_else(|| definition_location.clone());
    Some(
      find_preferred_macro_location(ctx.call_stack)
        .filter(|caller| caller.def.as_ref() != GENERATED_DEF && (caller.ns != original.ns || caller.def != original.def))
        .unwrap_or(original),
    )
  };
  let body_fn_hint = body_fn_hints.next();
  if let Some((source, _)) = body_fn_hints.next() {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      "a function may declare only one body fn-type; combine its fields into one declaration",
      "E_SCHEMA_DEF_MISMATCH",
      ctx.call_stack,
      hint_location(Some(&source)),
    ));
  }
  let body_fn_hint = body_fn_hint.or_else(|| {
    args
      .iter()
      .skip(2)
      .filter(|form| is_generated_fn_hint(form))
      .find_map(hint_signature)
  });
  let source = body_fn_hint.as_ref().map(|(source, _)| source.clone());
  let location = hint_location(source.as_ref());
  let signature = body_fn_hint.map(|(_, signature)| signature);
  if let Some(sig) = &signature
    && let Some(reason) = calcit::decode_boundary_shape_error(&CalcitTypeAnnotation::Fn(sig.clone()))
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      reason,
      "E_CODEC_DERIVE",
      ctx.call_stack,
      location,
    ));
  }
  let owner_name = format!("{}/{}", ctx.file_ns, def_name);
  if let Some(sig) = &signature {
    let hint_annotation = Arc::new(CalcitTypeAnnotation::Fn(sig.clone()));
    validate_annotation_types(
      &owner_name,
      "fn-type",
      &hint_annotation,
      ctx.file_ns,
      ctx.scope_types,
      ctx.call_stack,
      location.clone(),
    )?;
    ensure_annotation_slot_representatives(ctx.file_ns, &hint_annotation, ctx.check_warnings, ctx.call_stack)?;
  }
  Ok(BodyFnHint {
    signature,
    source,
    location,
  })
}

/// Validate a top-level definition's declared schema and return whether zero-arg helper inference applies.
#[allow(clippy::too_many_arguments)]
pub(super) fn validate_top_level_defn_schema(
  head: &CalcitSyntax,
  def_name: &str,
  args: &CalcitList,
  ys: &CalcitList,
  source_top_level_definition: bool,
  def_schema: &Arc<CalcitTypeAnnotation>,
  has_body_fn_hint: bool,
  definition_location: &NodeLocation,
  ctx: &PreprocessContext,
) -> Result<bool, CalcitErr> {
  if matches!(head, CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport)
    && !crate::snapshot::schema_annotation_is_missing(def_schema)
  {
    reject_wasm_boundary_dynamic(
      head,
      ctx.file_ns,
      def_name,
      def_schema,
      None,
      Some(definition_location.clone()),
      ctx.call_stack,
    )?;
  }
  // A zero-input helper has no caller-dependent parameter constraints.
  // Infer only absent contracts; an explicit Dynamic remains intentional.
  let infer_helper_schema = source_top_level_definition
    && matches!(head, CalcitSyntax::Defn)
    && ys.is_empty()
    && crate::snapshot::schema_annotation_is_missing(def_schema)
    && program::lookup_def_ffi(ctx.file_ns, def_name).is_none()
    && !has_body_fn_hint
    && !args.iter().skip(2).any(CalcitTypeAnnotation::hint_form_marks_async);
  if source_top_level_definition {
    let owner_name = format!("{}/{}", ctx.file_ns, def_name);
    if !infer_helper_schema {
      reject_strict_whole_dynamic_public_schema(
        head,
        ctx.file_ns,
        def_name,
        def_schema,
        has_body_fn_hint,
        ctx.call_stack,
        Some(definition_location.clone()),
      )?;
    }
    reject_strict_unbound_type_slot_schema(ctx.file_ns, def_name, def_schema, ctx.call_stack, Some(definition_location.clone()))?;
    reject_strict_bare_container_public_schema(ctx.file_ns, def_name, def_schema, ctx.call_stack, Some(definition_location.clone()))?;
    union_types::reject_inline_union_schema(ctx.file_ns, def_name, def_schema, ctx.call_stack, Some(definition_location.clone()))?;
    validate_annotation_types(
      &owner_name,
      "schema",
      def_schema,
      ctx.file_ns,
      ctx.scope_types,
      ctx.call_stack,
      Some(definition_location.clone()),
    )?;
    let schema_issues = validate_def_schema_during_preprocess(head, ctx.file_ns, def_name, ys, def_schema);
    if !schema_issues.is_empty() {
      let details = schema_issues.join("\n  - ");
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!("schema mismatch while preprocessing definition:\n  - {details}"),
        "E_SCHEMA_DEF_MISMATCH",
        ctx.call_stack,
        Some(definition_location.clone()),
      ));
    }
  }
  Ok(infer_helper_schema)
}

/// Lower a top-level `defn` backed by an embedded JS FFI implementation directly
/// to its checked callable interface, skipping the shadow Cirru body.
#[allow(clippy::too_many_arguments)]
pub(super) fn try_lower_embedded_js_ffi_defn(
  head: &CalcitSyntax,
  def_name: &str,
  info: &CalcitSymbolInfo,
  source_top_level_definition: bool,
  def_schema: &Arc<CalcitTypeAnnotation>,
  zs: &mut [Calcit],
  xs: &FingerVec<Calcit>,
  definition_location: &NodeLocation,
  ctx: &PreprocessContext,
) -> Result<Option<Calcit>, CalcitErr> {
  // A registered JS implementation replaces this declaration's entire
  // Cirru body. Keep its checked callable interface, not a proof or
  // executable lowering of the unselected shadow implementation.
  if source_top_level_definition
    && matches!(head, CalcitSyntax::Defn)
    && info.at_ns.as_ref() == ctx.file_ns
    && info.at_def.as_ref() == def_name
    && let Some(ffi) = program::lookup_def_ffi(ctx.file_ns, def_name)
    && crate::js_ffi_source::validate_js_source_in(&ffi, def_schema, ctx.file_ns)
      .map_err(|message| {
        CalcitErr::use_msg_stack_location(CalcitErrKind::Type, message, ctx.call_stack, Some(definition_location.clone()))
          .with_code("E_JS_FFI_CONTRACT")
      })?
      .is_some()
  {
    validate_js_ffi_definition_target(
      "embedded JS FFI declaration",
      Some(definition_location.clone()),
      ctx.file_ns,
      def_name,
      ctx.call_stack,
    )?;
    let CalcitTypeAnnotation::Fn(signature) = def_schema.as_ref() else {
      unreachable!("validated JS implementations have an explicit Fn schema")
    };
    for (parameter, annotation) in zs.iter_mut().zip(signature.arg_types.iter()) {
      if let Calcit::Local(local) = parameter {
        local.type_info = resolve_namespace_type_refs_for_body(annotation.clone(), ctx.file_ns);
      }
    }
    let mut lowered = xs.clone();
    lowered = lowered.push_right(Calcit::from(zs.to_vec()));
    lowered = lowered.push_right(Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::HintFn, Arc::from(ctx.file_ns)),
      signature.to_schema_calcit(),
    ]));
    return Ok(Some(Calcit::from(lowered)));
  }
  Ok(None)
}

/// Pending verification of a candidate redundant body `fn-type`/`hint-fn`
/// against an unhinted replay of the lambda body.
#[derive(Clone)]
pub(super) enum RedundantHintPending {
  Whole {
    location: NodeLocation,
    expected_signature: Arc<CalcitFnTypeAnnotation>,
    offered_return: Option<Arc<CalcitTypeAnnotation>>,
    callee_owned_generics: Arc<[Arc<str>]>,
    has_contextual_contract: bool,
    check_contextual_return: bool,
  },
  InputsWithOpenResult {
    written_return: Arc<CalcitTypeAnnotation>,
    location: NodeLocation,
    expected_signature: Arc<CalcitFnTypeAnnotation>,
    offered_return: Option<Arc<CalcitTypeAnnotation>>,
    callee_owned_generics: Arc<[Arc<str>]>,
    has_contextual_contract: bool,
    check_contextual_return: bool,
  },
}

/// Combined contextual callback and declared/body-hint contract for a `defn` body.
pub(super) struct ResolvedFnContract {
  pub(super) expected_callee_owned_generics: Arc<[Arc<str>]>,
  pub(super) borrows_capture_refinements: bool,
  pub(super) has_contextual_contract: bool,
  pub(super) check_contextual_return: bool,
  pub(super) offered_return: Option<Arc<CalcitTypeAnnotation>>,
  pub(super) expected_fn_schema: Option<Arc<CalcitFnTypeAnnotation>>,
  pub(super) redundant_hint_pending: Option<RedundantHintPending>,
  pub(super) infer_contextual_callback: bool,
  pub(super) contextual_return_constraint: Option<Arc<CalcitTypeAnnotation>>,
  pub(super) effective_fn_schema: Option<Arc<CalcitFnTypeAnnotation>>,
}

/// Build the callable signature an unannotated lambda actually receives for
/// redundant-hint comparison.
///
/// Non-`:pass` contextual callback slots already carry propagated `:state` /
/// `:io` features on `expected`, while `:pass` and `:async` are never inherited.
/// Non-effect, non-async lexical capabilities already active in the enclosing
/// `CURRENT_FN_FEATURES` (such as `:js-ffi`) are additionally inherited when
/// the expected slot also declares them.
fn expected_signature_for_redundant_hint(
  expected: &Arc<CalcitFnTypeAnnotation>,
  tail_expected: Option<&tail_context::Expected>,
  file_ns: &str,
) -> Arc<CalcitFnTypeAnnotation> {
  let Some(tail) = tail_expected else {
    return expected.clone();
  };
  let Some(enclosing) = session::with_session(|s| s.lexical.current_fn_features.borrow().clone()) else {
    return expected.clone();
  };
  let qualified = resolve_namespace_type_refs_for_body(tail.annotation.clone(), file_ns);
  let expanded = CalcitTypeAnnotation::expand_schema_alias(&qualified);
  let Some(tail_sig) = qualified
    .resolve_to_fn()
    .or_else(|| expanded.option_payload().and_then(|payload| payload.resolve_to_nonoptional_fn()))
  else {
    return expected.clone();
  };
  let allowed: HashSet<EdnTag> = tail_sig
    .features
    .iter()
    .filter(|feature| {
      !matches!(
        feature.ref_str(),
        "state" | "io" | calcit::PASS_EFFECTS_FEATURE | calcit::type_annotation::ASYNC_INVOCATION_FEATURE
      ) && enclosing.contains(*feature)
    })
    .cloned()
    .collect();
  if allowed.is_empty() {
    expected.clone()
  } else {
    let mut updated = expected.as_ref().clone();
    let mut merged = updated.features.as_ref().clone();
    merged.extend(allowed);
    updated.features = Arc::new(merged);
    Arc::new(updated)
  }
}

/// Consume the enclosing tail/callback context, merge any body `hint-fn` with
/// the declared schema, check WASM/body-hint constraints, and bind macro/generic types.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_effective_fn_contract(
  head: &CalcitSyntax,
  def_name: &str,
  args: &CalcitList,
  ys: &CalcitList,
  zs: &[Calcit],
  param_symbols: &[Arc<str>],
  source_owned: bool,
  source_top_level_definition: bool,
  def_schema: &Arc<CalcitTypeAnnotation>,
  body_fn_hint: BodyFnHint,
  body_types: &mut ScopeTypes,
  definition_location: &NodeLocation,
  ctx: &PreprocessContext,
) -> Result<(ResolvedFnContract, Option<Calcit>), CalcitErr> {
  let BodyFnHint {
    signature: body_fn_hint,
    source: body_fn_hint_source,
    location: body_fn_hint_location,
  } = body_fn_hint;

  // Inject declared argument types into the function body. Call-site checks alone are not
  // enough: without these bindings, local method dispatch and return inference inside a named
  // `defn` unnecessarily fall back to Dynamic. Anonymous callbacks read the offered contract.
  // The expected contract belongs to this function expression, not to
  // unrelated functions nested in its body or returned by a later macro.
  // A lambda in return position takes the enclosing declared result (#2637).
  let tail_expected = tail_context::take_for_current();
  let expected_context = tail_expected.as_ref().and_then(|expected| match expected.callback.as_ref() {
    Some(context) => Some(context.as_ref().clone()),
    None => expected
      .annotation
      .resolve_to_fn()
      .map(|signature| callback_parameter_context(signature, false, &[])),
  });
  let expected_callee_owned_generics = expected_context
    .as_ref()
    .map(|context| context.callee_owned_generics.clone())
    .unwrap_or_else(|| Arc::from([]));
  let borrows_capture_refinements = expected_context.as_ref().is_some_and(|context| context.immediate) && body_types.has_refinements();
  // A direct invocation runs after its already-checked arguments. An
  // escaping closure cannot borrow temporary facts about captured locals.
  if !expected_context.as_ref().is_some_and(|context| context.immediate) {
    invalidate_assignable_refinements(body_types);
  }
  let has_contextual_contract = expected_context.as_ref().is_some_and(|context| context.member_inputs);
  let check_contextual_return = expected_context.as_ref().is_some_and(|context| context.check_return);
  let offered_return = expected_context.as_ref().and_then(|context| context.offered_return.clone());
  let redundant_hint_override = expected_context.as_ref().map(|context| context.redundant_hint.clone());
  let truncate_rest_prefix = |signature: Arc<CalcitFnTypeAnnotation>| {
    // A fixed callback context describes individual inputs, not a rest
    // binding's collected List. Do not mislabel that List as a String (or
    // another fixed input). Preserve the proven fixed prefix and the
    // independent result of handlers that never inspect their open rest.
    if signature.rest_type.is_none()
      && let Some(rest_index) = zs
        .iter()
        .position(|param| matches!(param, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
    {
      let fixed_count = zs[..rest_index].iter().filter(|param| matches!(param, Calcit::Local(_))).count();
      let mut context = signature.as_ref().clone();
      context.arg_types.truncate(fixed_count);
      Arc::new(context)
    } else {
      signature
    }
  };
  let expected_fn_schema = expected_context.map(|context| truncate_rest_prefix(context.signature));
  let has_body_fn_hint = body_fn_hint.is_some();
  // A source-written hint that repeats the callback contract is noise (#2636).
  let mut redundant_hint_pending = None;
  if !source_top_level_definition
    && !redundant_hint::is_suppressed()
    && let (Some(hint), Some(expected), Some(source), Some(location)) = (
      body_fn_hint.as_ref(),
      expected_fn_schema.as_ref(),
      body_fn_hint_source.as_ref(),
      body_fn_hint_location.as_ref(),
    )
    && !is_generated_fn_hint(source)
    && should_emit_project_source_lint(ctx.file_ns)
    && location.ns.as_ref() == ctx.file_ns
  {
    let candidate = match redundant_hint_override {
      Some(RedundantHintContext::Independent(None)) => None,
      Some(RedundantHintContext::Independent(Some(independent))) => Some((
        truncate_rest_prefix(independent.signature),
        independent.callee_owned_generics,
        independent.offered_return,
      )),
      Some(RedundantHintContext::SameAsExpected) | None => {
        Some((expected.clone(), expected_callee_owned_generics.clone(), offered_return.clone()))
      }
    };
    if let Some((compare_expected, compare_binders, compare_offered_return)) = candidate {
      let expected_for_redundant_hint = expected_signature_for_redundant_hint(&compare_expected, tail_expected.as_ref(), ctx.file_ns);
      match redundant_hint::compare_with_expected(hint, &expected_for_redundant_hint, &compare_binders, ctx.file_ns) {
        redundant_hint::HintRepeat::Whole => {
          redundant_hint_pending = Some(RedundantHintPending::Whole {
            location: location.clone(),
            expected_signature: compare_expected,
            offered_return: compare_offered_return,
            callee_owned_generics: compare_binders,
            has_contextual_contract,
            check_contextual_return,
          });
        }
        redundant_hint::HintRepeat::InputsWithOpenResult => {
          redundant_hint_pending = Some(RedundantHintPending::InputsWithOpenResult {
            written_return: hint.return_type.clone(),
            location: location.clone(),
            expected_signature: compare_expected,
            offered_return: compare_offered_return,
            callee_owned_generics: compare_binders,
            has_contextual_contract,
            check_contextual_return,
          });
        }
        redundant_hint::HintRepeat::No => {}
      }
    }
  }
  // Source-written inline defn and macro-expanded fn consume the same
  // parameter context. Neither owns the callee's temporary output variable.
  let infer_contextual_callback = !source_top_level_definition && !has_body_fn_hint && expected_fn_schema.is_some();
  let contextual_return_constraint = infer_contextual_callback.then(|| {
    expected_fn_schema
      .as_ref()
      .expect("a contextual callback has an expected signature")
      .return_type
      .clone()
  });
  let mut effective_fn_schema: Option<Arc<CalcitFnTypeAnnotation>> = body_fn_hint.or_else(|| match def_schema.as_ref() {
    CalcitTypeAnnotation::Fn(fn_annot) => Some(fn_annot.clone()),
    CalcitTypeAnnotation::Dynamic => expected_fn_schema.clone().map(|signature| {
      if signature.generics.is_empty()
        || signature
          .generics
          .iter()
          .any(|name| crate::calcit::type_annotation::source_type_variable(name) != name.as_ref())
      {
        signature
      } else {
        Arc::new(signature.with_lexical_binders())
      }
    }),
    _ => None,
  });
  let mut function_generic_aliases = None;
  if source_owned
    && let CalcitTypeAnnotation::Fn(declared) = def_schema.as_ref()
    && let Some(effective) = effective_fn_schema.as_ref()
  {
    // Both annotations describe the same function. Missing body fields
    // inherit declarations; written assumptions must satisfy that public
    // callable contract before they authorize checking the body.
    let (merged, aliases) = match body_fn_hint_source.as_ref() {
      Some(source) => CalcitTypeAnnotation::overlay_surrounding_fn_hint(source, declared, effective),
      None => (effective.as_ref().clone(), None),
    };
    if body_fn_hint_source.is_some() {
      let mut declared_scope = body_types.clone();
      declared_scope.bind_function_generics(declared, ctx.file_ns);
      // Async is an existing source invocation property, not a new body
      // assumption about which argument values a public caller supplies.
      let expected = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(if merged.is_async_invocation() {
        declared.with_async_invocation()
      } else {
        declared.as_ref().clone()
      })));
      let actual = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(merged.clone())));
      // Compare imported names by their declaration: a `:refer`-imported
      // `Tree` and `fixture.model/Tree` are one type (#2577).
      let proved_expected = resolve_namespace_type_refs_for_body(expected.clone(), ctx.file_ns);
      let proved_actual = resolve_namespace_type_refs_for_body(actual.clone(), ctx.file_ns);
      if !declared_scope
        .call_type_proof(&[], std::slice::from_ref(&proved_expected), std::slice::from_ref(&proved_actual))
        .prove(&proved_actual, &proved_expected)
        .is_proven()
      {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!("function body hint cannot prove the declared callable contract: body {actual}, declared {expected}"),
          "E_SCHEMA_DEF_MISMATCH",
          ctx.call_stack,
          body_fn_hint_location,
        ));
      }
    }
    function_generic_aliases = aliases;
    effective_fn_schema = Some(Arc::new(merged));
  }
  if matches!(head, CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport) {
    reject_wasm_boundary_dynamic(
      head,
      ctx.file_ns,
      def_name,
      def_schema,
      effective_fn_schema.as_ref(),
      body_fn_hint_location.clone().or_else(|| Some(definition_location.clone())),
      ctx.call_stack,
    )?;
  }
  if args.iter().skip(2).any(CalcitTypeAnnotation::hint_form_marks_async)
    && let Some(signature) = effective_fn_schema.as_ref()
  {
    effective_fn_schema = Some(Arc::new(signature.with_async_invocation()));
  }
  if let CalcitTypeAnnotation::Macro(signature) = def_schema.as_ref() {
    for (param_sym, type_info) in param_symbols.iter().zip(strict_macro_body_parameter_types(signature)) {
      body_types.bind_parameter(param_sym.clone(), type_info);
    }
  }
  if let Some(fn_annot) = &effective_fn_schema {
    if body_fn_hint_source.as_ref().is_some_and(|source| {
      CalcitTypeAnnotation::surrounding_fn_hint_declares(source, "args")
        || CalcitTypeAnnotation::surrounding_fn_hint_declares(source, "rest")
    }) {
      // Callable subtyping alone cannot turn a fixed source parameter
      // into the collected List represented by a rest binding.
      let issues = validate_def_schema_during_preprocess(head, ctx.file_ns, def_name, ys, &CalcitTypeAnnotation::Fn(fn_annot.clone()));
      if !issues.is_empty() {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "body hint schema mismatch while preprocessing definition:\n  - {}",
            issues.join("\n  - ")
          ),
          "E_SCHEMA_DEF_MISMATCH",
          ctx.call_stack,
          body_fn_hint_location,
        ));
      }
    }
    body_types.bind_function_generics(fn_annot, ctx.file_ns);
    if let Some(aliases) = function_generic_aliases.as_ref() {
      body_types.bind_generic_aliases(aliases);
    }
  }

  Ok((
    ResolvedFnContract {
      expected_callee_owned_generics,
      borrows_capture_refinements,
      has_contextual_contract,
      check_contextual_return,
      offered_return,
      expected_fn_schema,
      redundant_hint_pending,
      infer_contextual_callback,
      contextual_return_constraint,
      effective_fn_schema,
    },
    body_fn_hint_source,
  ))
}

/// Infer a closed contract for an unannotated zero-argument top-level helper,
/// or fall back to strict whole-dynamic public schema rejection when inference is open.
#[allow(clippy::too_many_arguments)]
pub(super) fn infer_zero_arg_helper_schema(
  head: &CalcitSyntax,
  def_name: &str,
  def_schema: &Arc<CalcitTypeAnnotation>,
  body_types: &ScopeTypes,
  xs: &mut FingerVec<Calcit>,
  processed_body: &mut Vec<Calcit>,
  effective_fn_schema: &mut Option<Arc<CalcitFnTypeAnnotation>>,
  prev_features: &Option<Arc<HashSet<EdnTag>>>,
  definition_location: &NodeLocation,
  ctx: &PreprocessContext,
) -> Result<(), CalcitErr> {
  let inferred = type_inference::infer_unhinted_callback_signature(&xs.clone().into(), body_types)
    .filter(inferred_helper_contract_is_closed)
    .filter(|_| !helper_body_has_recursive_edge(&Calcit::from(processed_body.clone())));
  if let Some(CalcitTypeAnnotation::Fn(signature)) = inferred.as_deref() {
    *effective_fn_schema = Some(signature.clone());
    let hint = Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::HintFn, Arc::from(ctx.file_ns)),
      signature.to_schema_calcit(),
    ]);
    let mut forms = xs.to_vec();
    forms.insert(3, hint.clone());
    *xs = FingerVec::from(forms);
    processed_body.insert(0, hint);
    Ok(())
  } else {
    // Compatibility mode retains its previous open contract, while
    // strict mode still rejects an unproved boundary.
    session::with_session(|s| (*s.lexical.current_fn_features.borrow_mut()).clone_from(prev_features));
    reject_strict_whole_dynamic_public_schema(
      head,
      ctx.file_ns,
      def_name,
      def_schema,
      false,
      ctx.call_stack,
      Some(definition_location.clone()),
    )
  }
}
