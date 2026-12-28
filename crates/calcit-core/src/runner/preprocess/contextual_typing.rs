use super::*;

#[derive(Clone)]
pub(super) struct IndependentCallbackContext {
  pub(super) signature: Arc<CalcitFnTypeAnnotation>,
  pub(super) callee_owned_generics: Arc<[Arc<str>]>,
  pub(super) offered_return: Option<Arc<CalcitTypeAnnotation>>,
}

#[derive(Clone, Default)]
pub(super) enum RedundantHintContext {
  /// Use the offered `signature`, `callee_owned_generics`, and `offered_return` directly.
  #[default]
  SameAsExpected,
  /// Call site specialized `signature` from the callback's own `fn-type`/`hint-fn`.
  /// Compare and replay against this hint-independent contract instead (or `None`
  /// when no callback contract existed without the hint).
  Independent(Option<IndependentCallbackContext>),
}

/// Keep proven member inputs distinct from incomplete inference (e.g. pair slots).
/// Travels on the one expected-type offer (`tail_context::Expected.callback`),
/// so only the function expression written in the offered position reads it.
#[derive(Clone)]
pub(super) struct ExpectedFunctionContext {
  pub(super) signature: Arc<CalcitFnTypeAnnotation>,
  pub(super) member_inputs: bool,
  pub(super) immediate: bool,
  /// Output binders declared by the callee or synthesized by its checked call
  /// contract. Their ownership distinguishes unresolved result slots from
  /// captured lexical variables with the same source spelling.
  pub(super) callee_owned_generics: Arc<[Arc<str>]>,
  /// What the caller's own expected type says this callback returns, when
  /// the signature still leaves the result to inference (#2733). It types
  /// forms written in the callback's return position and is never a
  /// constraint or evidence for the callee's variables.
  pub(super) offered_return: Option<Arc<CalcitTypeAnnotation>>,
  pub(super) check_return: bool,
  pub(super) redundant_hint: RedundantHintContext,
}

pub(super) type ExpectedArgumentContext<'a> = (&'a Arc<CalcitTypeAnnotation>, bool, &'a [Arc<str>]);

/// Offers a callback contract to the function expression preprocessed next by
/// the current handler, and hides any other pending offer meanwhile (#2733).
pub(super) fn offer_callback(context: Option<ExpectedFunctionContext>) -> tail_context::TailScope {
  tail_context::TailScope::offer(context.map(|context| tail_context::Expected {
    annotation: Arc::new(CalcitTypeAnnotation::Fn(context.signature.clone())),
    position: "function in a typed position".into(),
    location: None,
    callback: Some(Arc::new(context)),
  }))
}

/// Compile an owned definition with its own input contract and no caller permissions.
/// Share this lexical scope between ordinary compilation and source-proof replay.
pub(super) struct DefinitionContextScope {
  pub(super) _generated: OutsideGeneratedSpecialization,
  pub(super) _tail: tail_context::TailScope,
  pub(super) _features: FunctionFeaturesScope,
  pub(super) _open_reason: FunctionOpenReasonScope,
  pub(super) _host_nullish: HostNullishReturnScope,
}

pub(super) fn is_top_level_fn_expression(source: &Calcit) -> bool {
  let Calcit::List(forms) = source else { return false };
  match forms.first() {
    Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "fn" => true,
    Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "def" => {
      matches!(forms.get(2), Some(Calcit::List(inner)) if matches!(inner.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "fn"))
    }
    _ => false,
  }
}

impl DefinitionContextScope {
  pub(super) fn enter(ns: &str, def: &str, source: &Calcit) -> Self {
    let context = if is_top_level_fn_expression(source)
      && let CalcitTypeAnnotation::Fn(signature) = program::lookup_def_schema(ns, def).as_ref()
    {
      Some(ExpectedFunctionContext {
        signature: signature.clone(),
        member_inputs: false,
        immediate: false,
        callee_owned_generics: Arc::from([]),
        offered_return: None,
        check_return: false,
        redundant_hint: RedundantHintContext::SameAsExpected,
      })
    } else {
      None
    };
    Self {
      _generated: OutsideGeneratedSpecialization::enter(),
      _tail: offer_callback(context),
      _features: FunctionFeaturesScope {
        previous: session::with_session(|s| s.lexical.current_fn_features.replace(None)),
      },
      _open_reason: FunctionOpenReasonScope {
        previous: session::with_session(|s| s.lexical.current_fn_open_reason.replace(None)),
      },
      _host_nullish: HostNullishReturnScope::enter(HashSet::new()),
    }
  }
}

/// A callee supplies contextual types and allowed callback effect features
/// (`:state` / `:io` on non-`:pass` slots), never lexical capabilities
/// (such as `:js-ffi`), `:pass`, or async invocation syntax.
pub(super) fn callback_parameter_context(
  signature: Arc<CalcitFnTypeAnnotation>,
  member_inputs: bool,
  callee_owned_generics: &[Arc<str>],
) -> ExpectedFunctionContext {
  let signature = if signature.features.is_empty() {
    signature
  } else if signature.is_pass_callback() {
    let mut context = signature.as_ref().clone();
    context.features = Arc::new(HashSet::new());
    Arc::new(context)
  } else {
    let inherited_effects: HashSet<EdnTag> = signature
      .features
      .iter()
      .filter(|feature| matches!(feature.ref_str(), "state" | "io"))
      .cloned()
      .collect();
    if inherited_effects.len() == signature.features.len() {
      signature
    } else {
      let mut context = signature.as_ref().clone();
      context.features = Arc::new(inherited_effects);
      Arc::new(context)
    }
  };
  ExpectedFunctionContext {
    signature,
    member_inputs,
    immediate: false,
    callee_owned_generics: Arc::from(callee_owned_generics),
    offered_return: None,
    check_return: false,
    redundant_hint: RedundantHintContext::SameAsExpected,
  }
}

/// If `expr` is an inline `fn`/`defn` expression carrying a source `fn-type`/`hint-fn`
/// form, return a shallow copy without those hint forms so call-site specialization
/// can compute the independent context visible without the hint.
pub(super) fn strip_source_fn_hint_from_expr(expr: &Calcit) -> Option<Calcit> {
  let Calcit::List(items) = expr else {
    return None;
  };
  let body_start = match items.first() {
    Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "fn" => 2,
    Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defn" => 3,
    Some(Calcit::Syntax(CalcitSyntax::Defn, _)) => 3,
    Some(Calcit::Import(import)) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "fn" => 2,
    _ => return None,
  };
  if items.len() <= body_start {
    return None;
  }
  let has_hint = items.iter().skip(body_start).any(is_source_hint_form);
  if !has_hint {
    return None;
  }
  let mut stripped = Vec::with_capacity(items.len());
  for (index, item) in items.iter().enumerate() {
    if index >= body_start && is_source_hint_form(item) {
      continue;
    }
    stripped.push(item.clone());
  }
  Some(Calcit::from(stripped))
}

/// Extract an independent callable context for redundant-hint comparison from an
/// expected annotation produced without the callback's own `fn-type`/`hint-fn`.
pub(super) fn redundant_hint_context_from_expected(
  expected: Option<&Arc<CalcitTypeAnnotation>>,
  callee_owned_generics: &[Arc<str>],
  offered_return: Option<Arc<CalcitTypeAnnotation>>,
) -> RedundantHintContext {
  let signature = expected
    .and_then(|annotation| {
      annotation
        .resolve_to_fn()
        .or_else(|| annotation.option_payload().and_then(|payload| payload.resolve_to_nonoptional_fn()))
    })
    .map(|sig| callback_parameter_context(sig, false, callee_owned_generics).signature);
  RedundantHintContext::Independent(signature.map(|signature| IndependentCallbackContext {
    signature,
    callee_owned_generics: Arc::from(callee_owned_generics),
    offered_return,
  }))
}

/// Resolve only a source function constructor, before its body needs context.
/// A shadowed `fn` must not acquire the core constructor's callable meaning.
pub(super) fn resolve_callback_constructor(
  expr: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  if let Calcit::List(items) = expr
    && let Some(head @ Calcit::Symbol { sym, .. }) = items.first()
    && matches!(sym.as_ref(), "fn" | "defn")
  {
    let resolved = preprocess_expr(head, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
    if matches!(resolved, Calcit::Syntax(CalcitSyntax::Defn, _))
      || matches!(&resolved, Calcit::Import(import) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "fn")
    {
      let mut values = vec![resolved];
      values.extend(items.iter().skip(1).cloned());
      return Ok(Calcit::from(values));
    }
  }
  Ok(expr.clone())
}

/// Carry collection member contexts into literal callbacks before evidence erasure.
pub(super) fn preprocess_argument_with_context(
  expr: &Calcit,
  context: Option<ExpectedArgumentContext<'_>>,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  preprocess_argument_with_offered_return(
    expr,
    context,
    None,
    None,
    scope_defs,
    scope_types,
    file_ns,
    check_warnings,
    call_stack,
  )
}

pub(super) fn finish_contextual_literal(
  processed: Vec<Calcit>,
  expr: &Calcit,
  constructor: CalcitProc,
  scope_types: &ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let arg_list = CalcitList::from(&processed[1..]);
  reject_pending_async_arguments(&processed[0], &arg_list, scope_types, call_stack)?;
  let proc_call_location = preferred_source_call_location(expr.get_location(), call_stack);
  let proc_call_def = proc_call_location
    .as_ref()
    .map(|loc| loc.def.clone())
    .or_else(|| call_stack.as_list().first().map(|f| f.def.clone()))
    .unwrap_or_else(|| Arc::from("??"));
  check_proc_arg_types(
    &constructor,
    &arg_list,
    scope_types,
    file_ns,
    &proc_call_def,
    proc_call_location,
    check_warnings,
  );
  Ok(Calcit::from(processed))
}

/// `preprocess_argument_with_context` for a callback argument whose result
/// the caller's expected type already names (see `offered_return`).
#[allow(clippy::too_many_arguments)]
pub(super) fn preprocess_argument_with_offered_return(
  expr: &Calcit,
  context: Option<ExpectedArgumentContext<'_>>,
  offered_return: Option<Arc<CalcitTypeAnnotation>>,
  direct_tag_position: Option<(Cow<'static, str>, Option<NodeLocation>)>,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  preprocess_argument_with_offered_return_and_hint_context(
    expr,
    context,
    offered_return,
    RedundantHintContext::SameAsExpected,
    direct_tag_position,
    scope_defs,
    scope_types,
    file_ns,
    check_warnings,
    call_stack,
  )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn preprocess_argument_with_offered_return_and_hint_context(
  expr: &Calcit,
  context: Option<ExpectedArgumentContext<'_>>,
  offered_return: Option<Arc<CalcitTypeAnnotation>>,
  redundant_hint: RedundantHintContext,
  direct_tag_position: Option<(Cow<'static, str>, Option<NodeLocation>)>,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let expected = context.map(|(annotation, _, _)| annotation);
  let member_inputs = context.is_some_and(|(_, member_inputs, _)| member_inputs);
  let callee_owned_generics = context.map(|(_, _, binders)| binders).unwrap_or_default();
  let literal_type = expected.and_then(|annotation| contextual_literal_type(expr, annotation));
  if let Some(CalcitTypeAnnotation::Map(key, value)) = literal_type.as_deref()
    && let Calcit::List(items) = expr
    && let Some(head) = items.first()
  {
    let processed_head = preprocess_expr(head, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
    if matches!(processed_head, Calcit::Proc(CalcitProc::NativeMap)) {
      let mut processed = vec![processed_head];
      for (index, item) in items.iter().skip(1).enumerate() {
        processed.push(preprocess_literal_member(
          item,
          Some((if index % 2 == 0 { key } else { value }, member_inputs, callee_owned_generics)),
          scope_defs,
          scope_types,
          file_ns,
          check_warnings,
          call_stack,
        )?);
      }
      return finish_contextual_literal(
        processed,
        expr,
        CalcitProc::NativeMap,
        scope_types,
        file_ns,
        check_warnings,
        call_stack,
      );
    }
  }
  // A `[]` literal with one item per slot takes each Tuple slot type by position.
  if let Some(CalcitTypeAnnotation::Tuple(slots)) = literal_type.as_deref()
    && let Calcit::List(items) = expr
    && let Some(head) = items.first()
  {
    let processed_head = preprocess_expr(head, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
    if matches!(processed_head, Calcit::Proc(CalcitProc::List)) {
      let mut processed = vec![processed_head];
      for (item, slot) in items.iter().skip(1).zip(slots.iter()) {
        processed.push(preprocess_literal_member(
          item,
          Some((slot, member_inputs, callee_owned_generics)),
          scope_defs,
          scope_types,
          file_ns,
          check_warnings,
          call_stack,
        )?);
      }
      return finish_contextual_literal(processed, expr, CalcitProc::List, scope_types, file_ns, check_warnings, call_stack);
    }
  }
  let member = match literal_type.as_deref() {
    Some(CalcitTypeAnnotation::List(member)) => Some((CalcitProc::List, member)),
    Some(CalcitTypeAnnotation::Set(member)) => Some((CalcitProc::Set, member)),
    _ => None,
  };
  if let Some((constructor, member)) = member
    && let Calcit::List(items) = expr
    && let Some(head) = items.first()
  {
    let processed_head = preprocess_expr(head, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
    if matches!(processed_head, Calcit::Proc(proc) if proc == constructor) {
      let mut processed = vec![processed_head];
      for item in items.iter().skip(1) {
        processed.push(preprocess_literal_member(
          item,
          Some((member, member_inputs, callee_owned_generics)),
          scope_defs,
          scope_types,
          file_ns,
          check_warnings,
          call_stack,
        )?);
      }
      return finish_contextual_literal(processed, expr, constructor, scope_types, file_ns, check_warnings, call_stack);
    }
  }
  if let Calcit::Symbol { sym, .. } = expr
    && has_deferred_let_lambda(sym, scope_types)
    && let Some(signature) = expected.and_then(|annotation| annotation.resolve_to_fn())
  {
    let context = callback_parameter_context(signature, member_inputs, callee_owned_generics);
    resolve_deferred_let_lambda(sym, scope_types, Some(context), file_ns, check_warnings, call_stack)?;
  }
  // An `Option (Fn …)` slot also takes a plain lambda (wrapped later by the
  // Option field lifting) or `Some $ fn …`; both see the payload contract (D4).
  let option_payload = expected.and_then(|annotation| annotation.option_payload());
  let callback = expected
    .and_then(|annotation| annotation.resolve_to_fn())
    .or_else(|| option_payload.as_ref().and_then(|payload| payload.resolve_to_nonoptional_fn()))
    .map(|signature| {
      Arc::new(ExpectedFunctionContext {
        offered_return,
        redundant_hint,
        ..callback_parameter_context(signature, member_inputs, callee_owned_generics)
      })
    });
  // Nested forms inherit the offer. Some call sites choose the exact tag slot
  // only after preprocessing, while literal members already know their slot.
  let offers_direct_tag = direct_tag_position.is_some();
  let (position, location) = direct_tag_position.unwrap_or((Cow::Borrowed("value in a typed position"), None));
  let _expected = tail_context::TailScope::offer(
    expected
      .filter(|_| literal_type.is_none() && (offers_direct_tag || !matches!(expr, Calcit::Tag(_))))
      .map(|annotation| tail_context::Expected {
        annotation: annotation.clone(),
        position,
        location,
        callback,
      }),
  );
  preprocess_expr(expr, scope_defs, scope_types, file_ns, check_warnings, call_stack)
}

/// Forms typed by the position they are written in (#2733): a bare tag where
/// an enum is expected, and a collection literal whose members take the
/// expected member type. Returns `None` when the form is typed bottom-up.
#[inline(never)]
pub(super) fn preprocess_expected_form(
  expr: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  // A bare tag where an enum is expected names its zero-payload variant (#2733).
  if let Calcit::Tag(_) = expr
    && tail_context::current_offer_is(|annotation| !annotation.contains_type_var())
    && let Some(expected) = tail_context::take_for_current()
  {
    let def_name = call_stack
      .as_list()
      .first()
      .map(|frame| frame.def.clone())
      .unwrap_or_else(|| Arc::from("?"));
    if let Some(rewritten) = coerce_tag_literal(
      expr,
      &expected.annotation,
      &expected.position,
      (file_ns, &def_name),
      call_stack,
      expected.location,
    )? {
      return Ok(Some(rewritten));
    }
  }
  // A collection literal hands the expected member type to its items (#2733).
  if tail_context::current_offer_is(|annotation| !annotation.contains_type_var() && contextual_literal_type(expr, annotation).is_some())
    && let Some(expected) = tail_context::take_for_current()
  {
    let processed = preprocess_argument_with_context(
      expr,
      Some((&expected.annotation, false, &[])),
      scope_defs,
      scope_types,
      file_ns,
      check_warnings,
      call_stack,
    )?;
    return Ok(Some(processed));
  }
  Ok(None)
}

/// The type the call being preprocessed is expected to produce, when it is
/// definite enough to read the callee's result variables from (#2733).
pub(super) fn offered_call_result() -> Option<Arc<CalcitTypeAnnotation>> {
  tail_context::peek_for_current()
    .map(|expected| expected.annotation)
    .filter(|offered| {
      contextual_generic_typing_enabled() && !offered.contains_type_var() && !matches!(offered.as_ref(), CalcitTypeAnnotation::Dynamic)
    })
}

/// Match a callee's result pattern against the offered call result. The
/// variables this fixes are a reading of the context only: arguments still
/// have to prove them on their own.
pub(super) fn offered_result_bindings(
  offered: Option<&Arc<CalcitTypeAnnotation>>,
  pattern: &Arc<CalcitTypeAnnotation>,
) -> Option<HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>> {
  let offered = offered?;
  if !pattern.contains_type_var() {
    return None;
  }
  let mut bindings = HashMap::new();
  if !offered.prove_with_bindings(pattern.as_ref(), &mut bindings).is_proven() {
    return None;
  }
  bindings.retain(|_, value| !matches!(value.as_ref(), CalcitTypeAnnotation::Dynamic));
  (!bindings.is_empty()).then_some(bindings)
}

/// The result a callback parameter is expected to produce once the offered
/// call result fixes the variable its contract leaves open.
pub(super) fn offered_callback_return(
  bindings: Option<&HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>>,
  expected: Option<&Arc<CalcitTypeAnnotation>>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let bindings = bindings?;
  let signature = expected?.resolve_to_nonoptional_fn()?;
  signature
    .return_type
    .contains_type_var()
    .then(|| signature.return_type.substitute_type_vars(bindings))
    .filter(|result| !result.contains_type_var())
}

/// A generic value parameter filled in from the offered call result.
pub(super) fn offered_value_slot(
  bindings: Option<&HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>>,
  expected: Option<&Arc<CalcitTypeAnnotation>>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let bindings = bindings?;
  let slot = match expected?.as_ref() {
    CalcitTypeAnnotation::Variadic(item) => item,
    _ => expected?,
  };
  (slot.contains_type_var() && slot.resolve_to_nonoptional_fn().is_none())
    .then(|| slot.substitute_type_vars(bindings))
    .filter(|slot| !slot.contains_type_var())
}

/// A literal's member in its expected member type: like an argument, and a
/// bare tag there names a zero-payload variant of an expected enum (#2733).
pub(super) fn preprocess_literal_member(
  expr: &Calcit,
  context: Option<ExpectedArgumentContext<'_>>,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let form = preprocess_argument_with_offered_return(
    expr,
    context,
    None,
    Some(("collection member".into(), None)),
    scope_defs,
    scope_types,
    file_ns,
    check_warnings,
    call_stack,
  )?;
  // A member is still an argument of the literal's constructor call, so a
  // branch that silently yields nil is rejected as on the plain call path.
  // A slot that declares nullability admits an explicit nil join (`if cond val nil`),
  // never an else-less `if`/`when` that yields `&unit`.
  let nil_policy = if context.is_some_and(|(slot, _, _)| matches!(slot.as_ref(), CalcitTypeAnnotation::Nullable(_))) {
    NilBranchPolicy::AllowNilJoinOnly
  } else {
    NilBranchPolicy::RejectAll
  };
  check_value_position_nil_branch(&form, "call argument", nil_policy, scope_types, file_ns, call_stack, None)?;
  Ok(form)
}

/// The expected List, Tuple, Set or Map shape for a collection literal.
pub(super) fn contextual_literal_type(expr: &Calcit, expected: &Arc<CalcitTypeAnnotation>) -> Option<Arc<CalcitTypeAnnotation>> {
  let Calcit::List(items) = expr else { return None };
  let head = items.first()?;
  let constructor = match head {
    Calcit::Proc(proc) => *proc,
    Calcit::Symbol { sym, .. } => sym.parse::<CalcitProc>().ok()?,
    Calcit::Import(import) if import.ns.as_ref() == calcit::CORE_NS => import.def.parse::<CalcitProc>().ok()?,
    _ => return None,
  };
  if !matches!(constructor, CalcitProc::NativeMap | CalcitProc::List | CalcitProc::Set) {
    return None;
  }

  let expected = CalcitTypeAnnotation::expand_schema_alias(expected);
  let matches_shape = match (constructor, expected.as_ref()) {
    (CalcitProc::NativeMap, CalcitTypeAnnotation::Map(..)) => items.len() % 2 == 1,
    (CalcitProc::List, CalcitTypeAnnotation::Tuple(slots)) => items.len() == slots.len() + 1,
    (CalcitProc::List, CalcitTypeAnnotation::List(_)) | (CalcitProc::Set, CalcitTypeAnnotation::Set(_)) => true,
    _ => false,
  };
  (matches_shape
    && !items.iter().skip(1).any(|item| {
      matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) || matches!(item, Calcit::Symbol { sym, .. } if sym.as_ref() == "&")
    }))
  .then_some(expected)
}

/// Assertion audits and migration scans need the same generic callback bindings as strict checking.
pub(super) fn contextual_generic_typing_enabled() -> bool {
  strict_types_enabled() || session::with_session(|s| s.audit.require_assertion_proof.get() || s.audit.contextual_generic_typing.get())
}

pub(super) fn output_only_callback_generics(
  generics: &[Arc<str>],
  arguments: &[Arc<CalcitTypeAnnotation>],
  rest: Option<&Arc<CalcitTypeAnnotation>>,
) -> HashSet<Arc<str>> {
  // Only defer a callback result variable when the same call has a separate,
  // non-callback argument that can establish it. A result-only variable such
  // as `K` in `Fn<T> -> K` must still be inferred from the callback body when no
  // other argument contributes evidence (for example `group-by`).
  fn unwrap_variadic(annotation: &Arc<CalcitTypeAnnotation>) -> &Arc<CalcitTypeAnnotation> {
    match annotation.as_ref() {
      CalcitTypeAnnotation::Variadic(inner) => inner,
      _ => annotation,
    }
  }
  let ordinary_variables = arguments
    .iter()
    .chain(rest)
    .map(unwrap_variadic)
    .filter(|argument| argument.resolve_to_nonoptional_fn().is_none())
    .flat_map(|argument| crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(argument)))
    .filter(|variable| generics.contains(variable))
    .collect::<HashSet<_>>();
  let mut output_only = HashSet::new();
  for argument in arguments.iter().chain(rest).map(unwrap_variadic) {
    let Some(callback) = argument.resolve_to_nonoptional_fn() else {
      continue;
    };
    let mut callback_inputs = callback.arg_types.clone();
    callback_inputs.extend(callback.rest_type.iter().cloned());
    let input_variables = crate::calcit::type_annotation::free_type_variable_names(&callback_inputs);
    let output_variables = crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&callback.return_type));
    for variable in output_variables {
      if ordinary_variables.contains(&variable) && !input_variables.iter().any(|input| input == &variable) {
        output_only.insert(variable);
      }
    }
  }
  output_only
}

/// Callee variables that a callback mentions (as input or result) and that a
/// later ordinary argument also carries, e.g. `Store` and `Op` in
/// `Fn (Fn Store Op (-> Store)) Store Op …`. The callback comes first in
/// source order, so its context must take them from those arguments (#2648).
pub(super) fn later_evidenced_callback_generics(generics: &[Arc<str>], arguments: &[Arc<CalcitTypeAnnotation>]) -> HashSet<Arc<str>> {
  let names = |annotation: &Arc<CalcitTypeAnnotation>| {
    crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(annotation))
      .into_iter()
      .filter(|name| generics.contains(name))
      .collect::<Vec<_>>()
  };
  let mut evidenced = HashSet::new();
  for (index, argument) in arguments.iter().enumerate() {
    if argument.resolve_to_nonoptional_fn().is_none() {
      continue;
    }
    let later = arguments
      .iter()
      .skip(index + 1)
      .filter(|later| later.resolve_to_nonoptional_fn().is_none())
      .flat_map(names)
      .collect::<HashSet<_>>();
    evidenced.extend(names(argument).into_iter().filter(|name| later.contains(name)));
  }
  evidenced
}

/// Generics bound from ordinary arguments before any callback is preprocessed:
/// those only a callback returns, and those a later argument fixes (#2648).
pub(super) fn pregathered_callback_generics(
  generics: &[Arc<str>],
  arguments: &[Arc<CalcitTypeAnnotation>],
  rest: Option<&Arc<CalcitTypeAnnotation>>,
) -> HashSet<Arc<str>> {
  let mut pregathered = output_only_callback_generics(generics, arguments, rest);
  // Rest values follow every fixed parameter, so they are later evidence too.
  let with_rest = arguments.iter().chain(rest).cloned().collect::<Vec<_>>();
  pregathered.extend(later_evidenced_callback_generics(generics, &with_rest));
  pregathered
}

#[inline(never)]
pub(super) fn preprocess_immediate_call_context(
  xs: &CalcitList,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Option<(Calcit, CalcitList)>, CalcitErr> {
  let head = &xs[0];
  let bound = match head {
    Calcit::Symbol { sym, .. } => {
      let Some(index) = deferred_let_lambda_index(sym, scope_types) else {
        return Ok(None);
      };
      let matches_call = session::with_session(|s| {
        let stack = s.flags.deferred_let_lambdas.borrow();
        let entry = &stack[index];
        entry.direct_call && entry.lambda.arity == xs.len() - 1
      });
      if !matches_call || matches!(xs.get(1), Some(Calcit::Method(..))) {
        return Ok(None);
      }
      Some(sym)
    }
    Calcit::List(definition) => {
      let Some(definition_head) = definition.first() else {
        return Ok(None);
      };
      if !(matches!(definition_head, Calcit::Syntax(CalcitSyntax::Defn, _))
        || matches!(definition_head, Calcit::Symbol { sym, .. } if matches!(sym.as_ref(), "fn" | "defn")))
      {
        return Ok(None);
      }
      let index = if matches!(definition_head, Calcit::Symbol { sym, .. } if sym.as_ref() == "fn") {
        1
      } else {
        2
      };
      let Some(Calcit::List(parameters)) = definition.get(index) else {
        return Ok(None);
      };
      if parameters.len() != xs.len() - 1
        || !parameters.iter().all(|parameter| {
          matches!(parameter, Calcit::Local(_)) || matches!(parameter, Calcit::Symbol { sym, .. } if !matches!(sym.as_ref(), "&" | "?"))
        })
      {
        return Ok(None);
      }
      let resolved_head = preprocess_expr(definition_head, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
      if !(matches!(resolved_head, Calcit::Syntax(CalcitSyntax::Defn, _))
        || matches!(&resolved_head, Calcit::Import(import) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "fn"))
      {
        return Ok(None);
      }
      None
    }
    _ => return Ok(None),
  };
  if xs.iter().skip(1).any(|arg| {
    matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) || matches!(arg, Calcit::Symbol { sym, .. } if sym.as_ref() == "&")
  }) {
    return Ok(None);
  }
  let mut processed_args = Vec::new();
  let mut input_types = Vec::new();
  for arg in xs.iter().skip(1) {
    let processed = preprocess_expr(arg, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
    input_types.push(resolve_type_value(&processed, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()));
    processed_args.push(processed);
  }
  let context = positional_lambda_context(input_types);
  let _context = if let Some(sym) = bound {
    // Keep both the body location and the call that supplied its input evidence.
    let start = check_warnings.borrow().len();
    let resolution = resolve_deferred_let_lambda(sym, scope_types, Some(context), file_ns, check_warnings, call_stack);
    let note = || let_lambda_call_note(sym, derive_list_call_expr_location(xs));
    for warning in check_warnings.borrow_mut().iter_mut().skip(start) {
      if reports_let_lambda_recheck(warning.code()) {
        warning.append_message(&note());
      }
    }
    resolution.map_err(|mut error| {
      if reports_let_lambda_recheck(error.code.as_deref()) {
        error.msg.push_str(&note());
      }
      error
    })?;
    None
  } else {
    Some(offer_callback(Some(context)))
  };
  let processed_head = preprocess_expr(head, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
  Ok(Some((processed_head, CalcitList::from(processed_args.as_slice()))))
}

pub(super) fn positional_lambda_context(arg_types: Vec<Arc<CalcitTypeAnnotation>>) -> ExpectedFunctionContext {
  let signature = Arc::new(CalcitFnTypeAnnotation {
    open_reason: Default::default(),
    cases: Default::default(),
    guard: None,
    arg_types,
    runtime_arity: None,
    return_type: calcit::DYNAMIC_TYPE.clone(),
    rest_type: None,
    generics: Arc::new(vec![]),
    where_bounds: Arc::new(vec![]),
    fn_kind: SchemaKind::Fn,
    features: Arc::new(HashSet::new()),
  });
  ExpectedFunctionContext {
    signature,
    member_inputs: false,
    immediate: true,
    callee_owned_generics: Arc::from([]),
    offered_return: None,
    check_return: false,
    redundant_hint: RedundantHintContext::SameAsExpected,
  }
}
