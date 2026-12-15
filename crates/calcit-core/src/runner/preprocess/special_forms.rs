use super::*;

/// Parameter count of a `fn` literal whose parameters are plain names and
/// whose body declares no signature with `hint-fn`.
pub(super) fn plain_lambda_arity(form: &Calcit) -> Option<usize> {
  lambda_arity(form, false)
}

/// The parameter count of an `fn` literal with plain parameters; with
/// `allow_hint` its body may carry a `hint-fn`.
pub(super) fn lambda_arity(form: &Calcit, allow_hint: bool) -> Option<usize> {
  let Calcit::List(items) = form else { return None };
  if !matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "fn") {
    return None;
  }
  let Some(Calcit::List(parameters)) = items.get(1) else {
    return None;
  };
  let plain = parameters
    .iter()
    .all(|parameter| matches!(parameter, Calcit::Symbol { sym, .. } if !matches!(sym.as_ref(), "&" | "?")));
  let hinted = items.iter().skip(2).any(|item| {
    matches!(item, Calcit::List(body) if matches!(body.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "hint-fn")
      || matches!(body.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _))))
  });
  (plain && (allow_hint || !hinted) && items.len() > 2).then_some(parameters.len())
}

/// A lambda bound once may serve several argument types, so a re-check keeps
/// only failures of the values it passes on, such as an argument a typed
/// callee rejects; findings about the body itself, like a pattern that cannot
/// match one call's input, stay with the ordinary check of the binding.
pub(super) fn reports_let_lambda_recheck(code: Option<&str>) -> bool {
  code.is_some_and(|code| code.ends_with("_ARG_TYPE_MISMATCH") || code == "E_CALL_ARGUMENT_MISMATCH" || code == "E_CALL_NON_FUNCTION")
}

pub(super) fn let_lambda_call_note(sym: &str, location: Option<NodeLocation>) -> String {
  match location {
    Some(location) => format!(" (with the argument types of the call to `{sym}` at {location})"),
    None => format!(" (with the argument types of a call to `{sym}`)"),
  }
}

thread_local! {
  /// Lambdas whose bodies are being re-checked, to stop a body that calls its
  /// own binding name from re-checking itself.
  pub(super) static RECHECKING_LET_LAMBDAS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// Re-check a `&let`-bound lambda body with the argument types of one call,
/// like an immediately invoked lambda (#1655). Only diagnostics are kept; the
/// call keeps the body compiled at the binding.
pub(super) fn recheck_let_lambda_call(
  local: &CalcitLocal,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
  call_location: Option<&NodeLocation>,
) -> Result<(), CalcitErr> {
  let Some(lambda) = explicit_open::let_lambda(local, scope_types) else {
    return Ok(());
  };
  if args.len() != lambda.arity
    || args.iter().any(|arg| {
      matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) || matches!(arg, Calcit::Symbol { sym, .. } if sym.as_ref() == "&")
    })
  {
    return Ok(());
  }
  let arg_types: Vec<_> = args
    .iter()
    .map(|arg| resolve_type_value(arg, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()))
    .collect();
  if arg_types
    .iter()
    .all(|annotation| matches!(annotation.as_ref(), CalcitTypeAnnotation::Dynamic))
  {
    return Ok(());
  }
  let identity = Arc::as_ptr(&lambda) as usize;
  let entered = RECHECKING_LET_LAMBDAS.with(|stack| {
    let mut stack = stack.borrow_mut();
    if stack.contains(&identity) || stack.len() >= 4 {
      return false;
    }
    stack.push(identity);
    true
  });
  if !entered {
    return Ok(());
  }
  struct Leave;
  impl Drop for Leave {
    fn drop(&mut self) {
      RECHECKING_LET_LAMBDAS.with(|stack| {
        stack.borrow_mut().pop();
      });
    }
  }
  let _leave = Leave;
  let _context = offer_callback(Some(positional_lambda_context(arg_types)));
  let called_at = let_lambda_call_note(
    &local.sym,
    call_location.cloned().or_else(|| args.iter().find_map(Calcit::get_location)),
  );
  let mut types = lambda.scope_types.clone();
  let warnings = RefCell::new(vec![]);
  // The body was traced when it was bound; a re-check must not add a second
  // expression at the same source path.
  let suspended_trace = SOURCE_EXPRESSION_TRACE.with(|trace| trace.replace(None));
  struct ResumeTrace {
    trace: Option<SourceExpressionTrace>,
    outer_recheck: bool,
  }
  impl Drop for ResumeTrace {
    fn drop(&mut self) {
      IN_LET_LAMBDA_RECHECK.with(|flag| flag.set(self.outer_recheck));
      let trace = self.trace.take();
      SOURCE_EXPRESSION_TRACE.with(|current| current.replace(trace));
    }
  }
  let resume_trace = ResumeTrace {
    trace: suspended_trace,
    outer_recheck: IN_LET_LAMBDA_RECHECK.with(|flag| flag.replace(true)),
  };
  let rechecked = explicit_open::with_scope_locals(&lambda.scope_locals, || {
    preprocess_expr(&lambda.form, &lambda.scope_defs, &mut types, file_ns, &warnings, call_stack)
  });
  drop(resume_trace);
  // Warnings found before a failure are reported whatever happens to it.
  let mut target = check_warnings.borrow_mut();
  for mut warning in warnings.into_inner() {
    if !reports_let_lambda_recheck(warning.code()) {
      continue;
    }
    // The suffix names the call, so distinct calls stay distinct while a
    // body re-checked twice for the same call reports once.
    warning.append_message(&called_at);
    if target.iter().any(|existing| {
      existing.location() == warning.location() && existing.code() == warning.code() && existing.message() == warning.message()
    }) {
      continue;
    }
    target.push(warning);
  }
  drop(target);
  if let Err(mut error) = rechecked
    && reports_let_lambda_recheck(error.code.as_deref())
  {
    error.msg.push_str(&called_at);
    return Err(error);
  }
  Ok(())
}

/// A `&let`-bound lambda literal used once, compiled at that use (#2637).
pub(super) struct DeferredLetLambda {
  // A macro receiving the function as a value may generate multiple distinct calls.
  pub(super) direct_call: bool,
  pub(super) sym: Arc<str>,
  pub(super) placeholder: Arc<CalcitTypeAnnotation>,
  pub(super) lambda: Arc<explicit_open::LetLambda>,
  /// Lexical permissions where the literal is written, not where it is used.
  pub(super) features: Option<Arc<HashSet<EdnTag>>>,
  /// Lexical `(:open ...)` boundary reason where the literal is written.
  pub(super) open_reason: Option<calcit::FnOpenReason>,
  pub(super) resolved: Option<(Calcit, Arc<CalcitTypeAnnotation>)>,
}

thread_local! {
  pub(super) static DEFERRED_LET_LAMBDAS: RefCell<Vec<DeferredLetLambda>> = const { RefCell::new(Vec::new()) };
}

/// Owns one entry of `DEFERRED_LET_LAMBDAS`; dropping it, also on error, removes it.
pub(super) struct DeferredLetLambdaGuard {
  pub(super) index: usize,
}

impl DeferredLetLambdaGuard {
  pub(super) fn push(
    sym: Arc<str>,
    placeholder: Arc<CalcitTypeAnnotation>,
    lambda: Arc<explicit_open::LetLambda>,
    direct_call: bool,
  ) -> Self {
    let index = DEFERRED_LET_LAMBDAS.with(|stack| {
      let mut stack = stack.borrow_mut();
      stack.push(DeferredLetLambda {
        direct_call,
        sym,
        placeholder,
        lambda,
        features: CURRENT_FN_FEATURES.with(|cell| cell.borrow().clone()),
        open_reason: CURRENT_FN_OPEN_REASON.with(|cell| *cell.borrow()),
        resolved: None,
      });
      stack.len() - 1
    });
    Self { index }
  }

  /// The compiled binding value: as compiled at its use, or without a
  /// context when no use resolved the name (e.g. inside `quote`).
  pub(super) fn finish(
    self,
    file_ns: &str,
    check_warnings: &RefCell<Vec<LocatedWarning>>,
    call_stack: &CallStackList,
  ) -> Result<(Calcit, Arc<CalcitTypeAnnotation>), CalcitErr> {
    let (lambda, features, open_reason, resolved) = DEFERRED_LET_LAMBDAS.with(|stack| {
      let mut stack = stack.borrow_mut();
      let entry = &mut stack[self.index];
      (
        entry.lambda.clone(),
        entry.features.clone(),
        entry.open_reason,
        entry.resolved.take(),
      )
    });
    drop(self);
    match resolved {
      Some(resolved) => Ok(resolved),
      None => compile_let_lambda(&lambda, features, open_reason, None, file_ns, check_warnings, call_stack),
    }
  }
}

impl Drop for DeferredLetLambdaGuard {
  fn drop(&mut self) {
    DEFERRED_LET_LAMBDAS.with(|stack| stack.borrow_mut().truncate(self.index));
  }
}

pub(super) fn deferred_let_lambda_index(sym: &str, scope_types: &ScopeTypes) -> Option<usize> {
  let current = scope_types.get(sym)?;
  DEFERRED_LET_LAMBDAS.with(|stack| {
    stack
      .borrow()
      .iter()
      .rposition(|entry| entry.sym.as_ref() == sym && Arc::ptr_eq(&entry.placeholder, current))
  })
}

pub(super) fn has_deferred_let_lambda(sym: &str, scope_types: &ScopeTypes) -> bool {
  DEFERRED_LET_LAMBDAS.with(|stack| !stack.borrow().is_empty()) && deferred_let_lambda_index(sym, scope_types).is_some()
}

/// Compile the deferred lambda where its name is first resolved, with the
/// callback context of that position when it has one, in the binding's scope.
/// A macro can copy the single source use into several places, such as both
/// branches of an `if` whose scopes were split before the first one resolved
/// it; those later places still see the placeholder and get the compiled type.
pub(super) fn resolve_deferred_let_lambda(
  sym: &str,
  scope_types: &mut ScopeTypes,
  context: Option<ExpectedFunctionContext>,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let Some(index) = deferred_let_lambda_index(sym, scope_types) else {
    return Ok(());
  };
  let (lambda, features, open_reason, compiled) = DEFERRED_LET_LAMBDAS.with(|stack| {
    let entry = &stack.borrow()[index];
    (
      entry.lambda.clone(),
      entry.features.clone(),
      entry.open_reason,
      entry.resolved.as_ref().map(|(_, annotation)| annotation.clone()),
    )
  });
  if let Some(annotation) = compiled {
    scope_types.insert(Arc::from(sym), annotation);
    return Ok(());
  }
  let (form, annotation) = compile_let_lambda(&lambda, features, open_reason, context, file_ns, check_warnings, call_stack)?;
  DEFERRED_LET_LAMBDAS.with(|stack| {
    if let Some(entry) = stack.borrow_mut().get_mut(index) {
      entry.resolved = Some((form, annotation.clone()));
    }
  });
  scope_types.insert(Arc::from(sym), annotation);
  Ok(())
}

pub(super) fn compile_let_lambda(
  lambda: &explicit_open::LetLambda,
  features: Option<Arc<HashSet<EdnTag>>>,
  open_reason: Option<calcit::FnOpenReason>,
  context: Option<ExpectedFunctionContext>,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(Calcit, Arc<CalcitTypeAnnotation>), CalcitErr> {
  let _context = offer_callback(context);
  let _features = FunctionFeaturesScope {
    previous: CURRENT_FN_FEATURES.with(|cell| cell.replace(features)),
  };
  let _open_reason = FunctionOpenReasonScope {
    previous: CURRENT_FN_OPEN_REASON.with(|cell| cell.replace(open_reason)),
  };
  let mut types = lambda.scope_types.clone();
  let form = explicit_open::with_scope_locals(&lambda.scope_locals, || {
    preprocess_expr(&lambda.form, &lambda.scope_defs, &mut types, file_ns, check_warnings, call_stack)
  })?;
  let annotation = infer_type_from_expr(&form, &types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
  Ok((form, annotation))
}

/// Mutable captures need the ordinary binding-time identity and refinement replay.
fn captures_assignable_local(form: &Calcit, scope_defs: &HashSet<Arc<str>>) -> bool {
  ASSIGNABLE_LOCALS.with(|cell| match cell.borrow().as_ref() {
    Some(names) => names
      .iter()
      .any(|name| scope_defs.contains(name) && symbol_uses(std::iter::once(form), name).0 > 0),
    None => scope_defs.iter().any(|name| symbol_uses(std::iter::once(form), name).0 > 0),
  })
}

/// How often `sym` occurs in source forms, and whether any occurrence is a call head.
pub(super) fn symbol_uses<'a>(forms: impl Iterator<Item = &'a Calcit>, sym: &str) -> (usize, bool) {
  let mut count = 0;
  let mut called = false;
  for form in forms {
    match form {
      Calcit::Symbol { sym: current, .. } => count += usize::from(current.as_ref() == sym),
      Calcit::List(items) => {
        called |= matches!(items.first(), Some(Calcit::Symbol { sym: head, .. }) if head.as_ref() == sym);
        let (inner, inner_called) = symbol_uses(items.iter(), sym);
        count += inner;
        called |= inner_called;
      }
      _ => {}
    }
  }
  (count, called)
}

/// A source `hint-fn` form, which annotates the function rather than returning a value.
pub(super) fn is_source_hint_form(form: &Calcit) -> bool {
  matches!(form, Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "hint-fn")
    || matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _))))
}

pub fn preprocess_core_let(
  head: &CalcitSyntax,
  // where the symbol was defined
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  // Taken before the binding, which is never in return position.
  let mut tail_signature = tail_context::take_for_current();
  let mut xs: Vec<Calcit> = vec![Calcit::Syntax(head.to_owned(), Arc::from(head_ns))];
  let mut body_defs: HashSet<Arc<str>> = ctx.scope_defs.to_owned();
  let mut body_types: ScopeTypes = ctx.scope_types.clone();
  let mut let_lambda = None;
  let mut initializer_is_open = false;
  // A lambda bound once is compiled where its only use gives a context (#2637).
  let mut deferred: Option<DeferredLetLambdaGuard> = None;
  let binding = match args.first() {
    Some(Calcit::List(ys)) if ys.is_empty() => Calcit::from(CalcitList::default()),
    Some(Calcit::List(ys)) if ys.len() == 2 => {
      let (sym, info, location, existing_type) = match &ys[0] {
        Calcit::Symbol { sym, info, location } => (sym, info, location, None),
        // Macro-expanded conditions may reprocess an already lowered typed-access binding.
        Calcit::Local(local) => (&local.sym, &local.info, &local.location, Some(local.type_info.clone())),
        a => {
          return Err(
            CalcitErr::use_msg_stack_location(
              CalcitErrKind::Syntax,
              format!("invalid pair for &let binding: {a} {}", ys[1]),
              ctx.call_stack,
              a.get_location().or_else(|| ys[1].get_location()),
            )
            .with_code("E_LET_BINDING_SHAPE"),
          );
        }
      };
      let a = &ys[1];
      if existing_type.is_none() {
        let loc = NodeLocation::new(
          info.at_ns.to_owned(),
          info.at_def.to_owned(),
          location.to_owned().unwrap_or_default(),
        );
        check_symbol(sym, ys, loc, ctx.check_warnings);
      }
      body_defs.insert(sym.to_owned());
      let capture = |arity| explicit_open::LetLambda {
        form: a.to_owned(),
        arity,
        scope_defs: body_defs.clone(),
        scope_types: body_types.clone(),
        scope_locals: explicit_open::capture_scope_locals(),
      };
      let_lambda = (existing_type.is_none()).then(|| plain_lambda_arity(a)).flatten().map(capture);
      // A sole use can supply the literal's contextual type. Repeated calls
      // retain the ordinary binding and its per-call diagnostic recheck.
      if existing_type.is_none()
        && !ctx.scope_defs.contains("fn")
        && let Some(arity) = lambda_arity(a, true)
        && let (1, called) = symbol_uses(args.iter().skip(1), sym)
        && (!called || (arity > 0 && let_lambda.is_some() && !captures_assignable_local(a, ctx.scope_defs)))
      {
        let placeholder = Arc::new(CalcitTypeAnnotation::Dynamic);
        deferred = Some(DeferredLetLambdaGuard::push(
          sym.to_owned(),
          placeholder.clone(),
          Arc::new(let_lambda.take().unwrap_or_else(|| capture(arity))),
          called,
        ));
        let name = Calcit::Local(CalcitLocal {
          idx: CalcitLocal::track_sym(sym),
          sym: sym.to_owned(),
          info: Arc::new(CalcitSymbolInfo {
            at_ns: info.at_ns.to_owned(),
            at_def: info.at_def.to_owned(),
          }),
          location: location.to_owned(),
          type_info: placeholder.clone(),
        });
        body_types.insert(sym.to_owned(), placeholder);
        Calcit::from(CalcitList::from(&[name, Calcit::Nil]))
      } else {
        let form = preprocess_expr(a, &body_defs, &mut body_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack)?;
        // The initializer executes before the new binding shadows its name.
        propagate_scope_widening(ctx.scope_types, &body_types, &ScopeTypes::new(), None);

        // A branch made only of literals carries no coordinate; the binding name
        // written in this definition still locates it.
        let binding_location = location
          .as_ref()
          .map(|path| NodeLocation::new(info.at_ns.to_owned(), info.at_def.to_owned(), path.to_owned()));
        if existing_type.is_none() {
          // A nil join has no Calcit type since `Optional<T>` was removed (#2233), so
          // binding one is rejected like any other value use.
          check_value_position_nil_branch(
            &form,
            "let binding",
            NilBranchPolicy::RejectAll,
            &body_types,
            ctx.file_ns,
            ctx.call_stack,
            binding_location.as_ref(),
          )?;
        }
        // Only compatibility mode reaches here with a reported nil branch; the
        // binding is an open value there rather than a nullable `T`.
        let compat_nil_join =
          existing_type.is_none() && reported_implicit_nil_branch(&form, &body_types, ctx.file_ns, binding_location.as_ref()).is_some();
        let inferred_type = existing_type.unwrap_or_else(|| {
          if compat_nil_join {
            return crate::calcit::DYNAMIC_TYPE.clone();
          }
          infer_type_from_expr(&form, &body_types).unwrap_or_else(|| crate::calcit::DYNAMIC_TYPE.clone())
        });

        let name = Calcit::Local(CalcitLocal {
          idx: CalcitLocal::track_sym(sym),
          sym: sym.to_owned(),
          info: Arc::new(CalcitSymbolInfo {
            at_ns: info.at_ns.to_owned(),
            at_def: info.at_def.to_owned(),
          }),
          location: location.to_owned(),
          type_info: inferred_type.clone(),
        });

        // Check openness and impl-table completeness against the outer scope
        // before the shadowing binding is inserted.
        initializer_is_open = is_explicitly_open_expression(&form, &body_types);
        let incomplete_impls = !matches!(
          inferred_type.as_ref(),
          CalcitTypeAnnotation::StructDef(_)
            | CalcitTypeAnnotation::EnumDef(_)
            | CalcitTypeAnnotation::Struct(..)
            | CalcitTypeAnnotation::StructValue(_)
            | CalcitTypeAnnotation::Enum(..)
            | CalcitTypeAnnotation::EnumValue(_)
            | CalcitTypeAnnotation::TypeRef(..)
        ) || !type_inference::expr_has_complete_impls(&form, &inferred_type, &body_types);
        body_types.insert(sym.to_owned(), inferred_type);
        if incomplete_impls {
          body_types.mark_incomplete_impls(sym.to_owned());
        }

        Calcit::from(CalcitList::from(&[name, form]))
      }
    }
    Some(a @ Calcit::List(_)) => {
      return Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Syntax,
          format!("expected binding of a pair, got: {a}"),
          ctx.call_stack,
          a.get_location(),
        )
        .with_code("E_LET_BINDING_SHAPE"),
      );
    }
    Some(a) => {
      return Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Syntax,
          format!("expected binding of a pair, got: {a}"),
          ctx.call_stack,
          a.get_location(),
        )
        .with_code("E_LET_BINDING_SHAPE"),
      );
    }
    None => {
      return Err(
        CalcitErr::use_msg_stack(
          CalcitErrKind::Syntax,
          "expected binding of a pair, got nothing".to_owned(),
          ctx.call_stack,
        )
        .with_code("E_LET_BINDING_SHAPE"),
      );
    }
  };
  xs.push(binding);
  let mut proof_binding = proof_provenance::BindingScope::new();
  let mut explicit_open_binding = explicit_open::ExplicitOpenScope::new();
  if deferred.is_some()
    && let Some(Calcit::List(pair)) = xs.get(1)
    && let Some(local) = pair.first()
  {
    proof_binding.bind(local, None, &body_types);
    explicit_open_binding.bind(local, false);
  } else if let Some(Calcit::List(pair)) = xs.get(1)
    && let (Some(local), Some(value)) = (pair.first(), pair.get(1))
  {
    proof_binding.bind(local, Some(value), &body_types);
    // An alias stays explicitly open when its open type is computed from an
    // explicitly open value, e.g. an element read from a `List<Dynamic>` input
    // or a call to a declared `Fn ... (-> Dynamic)` helper.
    let open = matches!(local, Calcit::Local(binding) if body_types.get(&binding.sym).is_some_and(|annotation| contains_dynamic_type(annotation.as_ref())))
      && initializer_is_open;
    let callable = if resolve_type_value(value, &body_types).is_some_and(|annotation| annotation.resolve_to_nonoptional_fn().is_some())
    {
      match value {
        Calcit::Import(import) => lookup_callable_ns_def_for_preprocess(&import.ns, &import.def, ctx.check_warnings, ctx.call_stack)?,
        Calcit::Local(alias) => explicit_open::static_callee(alias, &body_types),
        Calcit::Fn { .. } => Some(value.clone()),
        _ => None,
      }
    } else {
      None
    };
    explicit_open_binding.bind(local, open);
    explicit_open::retain_static_callee(local, callable);
    if let Some(lambda) = let_lambda {
      explicit_open::retain_let_lambda(local, lambda);
    }
  }

  let mut skipped_head = false;
  let mut body_index = 0;
  let body_len = args.len().saturating_sub(1);
  args.traverse_result::<CalcitErr>(&mut |a| {
    if !skipped_head {
      skipped_head = true;
      return Ok(());
    }
    body_index += 1;
    let _tail = tail_context::TailScope::offer(if body_index == body_len { tail_signature.take() } else { None });
    let form = preprocess_expr(a, &body_defs, &mut body_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack)?;
    condition_evidence::establish_normal_exit(&form, &mut body_types);
    xs.push(form);
    Ok(())
  })?;
  if let Some(guard) = deferred.take() {
    let (form, annotation) = guard.finish(ctx.file_ns, ctx.check_warnings, ctx.call_stack)?;
    if let Some(Calcit::List(pair)) = xs.get(1)
      && let Some(Calcit::Local(local)) = pair.first()
    {
      let mut local = local.clone();
      local.type_info = annotation;
      xs[1] = Calcit::from(CalcitList::from(&[Calcit::Local(local), form]));
    }
  }
  let shadowed = match xs.get(1) {
    Some(Calcit::List(pair)) => match pair.first() {
      Some(Calcit::Local(local)) => Some(local.sym.as_ref()),
      _ => None,
    },
    _ => None,
  };
  propagate_scope_widening(ctx.scope_types, &body_types, &ScopeTypes::new(), shadowed);
  Ok(Calcit::List(Arc::from(CalcitList::Vector(xs))))
}

pub fn preprocess_quote(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  _scope_defs: &HashSet<Arc<str>>,
  _file_ns: &str,
) -> Result<Calcit, CalcitErr> {
  let mut xs: FingerVec<Calcit> = FingerVec::from(&[Calcit::Syntax(head.to_owned(), Arc::from(head_ns))]);

  args.traverse_result::<CalcitErr>(&mut |a| {
    xs = xs.push_right(a.to_owned());
    Ok(())
  })?;
  Ok(Calcit::List(Arc::new(xs.into())))
}

/// Lexically validate a relative path for `include-text` / `include-bytes`,
/// rejecting empty paths, NUL bytes, absolute/rooted paths, and `..` traversal
/// that would escape the project root before touching the filesystem.
fn validate_include_relative_path(raw: &str) -> Result<(), String> {
  use std::path::{Component, Path};

  if raw.is_empty() {
    return Err("path cannot be empty".to_owned());
  }
  if raw.contains('\0') {
    return Err("path cannot contain NUL bytes".to_owned());
  }
  let path = Path::new(raw);
  if path.is_absolute() || raw.starts_with('/') || raw.starts_with('\\') {
    return Err(format!(
      "absolute path `{raw}` is forbidden; use a path relative to the project root"
    ));
  }
  let mut depth: isize = 0;
  for component in path.components() {
    match component {
      Component::Prefix(_) | Component::RootDir => {
        return Err(format!(
          "absolute path `{raw}` is forbidden; use a path relative to the project root"
        ));
      }
      Component::CurDir => {}
      Component::Normal(_) => {
        depth += 1;
      }
      Component::ParentDir => {
        depth -= 1;
        if depth < 0 {
          return Err(format!("path `{raw}` escapes the project root directory"));
        }
      }
    }
  }
  if depth == 0 {
    return Err(format!("path `{raw}` must name a file inside the project root"));
  }
  Ok(())
}

/// Preprocess `(include-text |relative/path)` or `(include-bytes |relative/path)`
/// into a static `Calcit::Str` or `Calcit::Buffer` literal at compile time.
pub fn preprocess_include_file(head: &CalcitSyntax, args: &CalcitList, ctx: &PreprocessContext) -> Result<Calcit, CalcitErr> {
  let form_name = head.as_ref();
  let error_location = ctx.call_location.clone().or_else(|| args.first().and_then(Calcit::get_location));

  if args.len() != 1 {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Syntax,
      format!(
        "`{form_name}` expects exactly 1 static string literal path argument, got {}",
        args.len()
      ),
      "E_INCLUDE_PATH_INVALID",
      ctx.call_stack,
      error_location,
    ));
  }

  let rel_path = match args.first() {
    Some(Calcit::Str(s)) => s.as_ref(),
    Some(other) => {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Syntax,
        format!("`{form_name}` requires a static string literal path argument (dynamic expressions are not allowed), got `{other}`"),
        "E_INCLUDE_PATH_INVALID",
        ctx.call_stack,
        other.get_location().or(error_location),
      ));
    }
    None => unreachable!("checked args.len() == 1"),
  };

  if let Err(reason) = validate_include_relative_path(rel_path) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Syntax,
      format!("`{form_name}` invalid path: {reason}"),
      "E_INCLUDE_PATH_INVALID",
      ctx.call_stack,
      error_location,
    ));
  }

  let base_dir = match program::active_include_base_dir() {
    Some(dir) => dir,
    None => std::env::current_dir().map_err(|err| {
      CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Syntax,
        format!("`{form_name}` failed to determine project root directory: {err}"),
        "E_INCLUDE_FILE_READ",
        ctx.call_stack,
        error_location.clone(),
      )
    })?,
  };

  let canonical_base = std::fs::canonicalize(&base_dir).map_err(|err| {
    CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Syntax,
      format!(
        "`{form_name}` failed to resolve project root directory `{}`: {err}",
        base_dir.display()
      ),
      "E_INCLUDE_FILE_READ",
      ctx.call_stack,
      error_location.clone(),
    )
  })?;

  let candidate = canonical_base.join(rel_path);
  let canonical_target = match std::fs::canonicalize(&candidate) {
    Ok(target) => target,
    Err(err) => {
      // Record the pending normalized path (already lexically confined under
      // `canonical_base`) so watch mode can subscribe to an existing ancestor
      // directory and recover once the missing file is created.
      program::record_included_file(candidate);
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Syntax,
        format!("`{form_name}` failed to locate `{rel_path}` under `{}`: {err}", base_dir.display()),
        "E_INCLUDE_FILE_READ",
        ctx.call_stack,
        error_location,
      ));
    }
  };

  if !canonical_target.starts_with(&canonical_base) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Syntax,
      format!(
        "`{form_name}` resolved path `{rel_path}` escapes the project root directory `{}`",
        base_dir.display()
      ),
      "E_INCLUDE_PATH_INVALID",
      ctx.call_stack,
      error_location,
    ));
  }

  program::record_included_file(canonical_target.clone());

  match head {
    CalcitSyntax::IncludeText => {
      let text = std::fs::read_to_string(&canonical_target).map_err(|err| {
        CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Syntax,
          format!("`{form_name}` failed to read UTF-8 text file `{rel_path}`: {err}"),
          "E_INCLUDE_FILE_READ",
          ctx.call_stack,
          error_location,
        )
      })?;
      Ok(Calcit::Str(Arc::from(text)))
    }
    CalcitSyntax::IncludeBytes => {
      let bytes = std::fs::read(&canonical_target).map_err(|err| {
        CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Syntax,
          format!("`{form_name}` failed to read binary file `{rel_path}`: {err}"),
          "E_INCLUDE_FILE_READ",
          ctx.call_stack,
          error_location,
        )
      })?;
      Ok(Calcit::Buffer(Arc::from(bytes)))
    }
    _ => unreachable!("preprocess_include_file only handles IncludeText and IncludeBytes"),
  }
}

pub fn preprocess_defref(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let mut xs: FingerVec<Calcit> = FingerVec::from(&[Calcit::Syntax(head.to_owned(), Arc::from(head_ns))]);

  args.traverse_result::<CalcitErr>(&mut |a| {
    // TODO
    let form = preprocess_expr(a, ctx.scope_defs, ctx.scope_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack)?;
    xs = xs.push_right(form);
    Ok(())
  })?;
  Ok(Calcit::List(Arc::new(CalcitList::List(xs))))
}

/// need to handle experssions inside unquote snippets
pub fn preprocess_quasiquote(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let mut xs: FingerVec<Calcit> = FingerVec::from(&[Calcit::Syntax(head.to_owned(), Arc::from(head_ns))]);

  args.traverse_result::<CalcitErr>(&mut |a| {
    let form = preprocess_quasiquote_internal(a, ctx.scope_defs, ctx.scope_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack)?;
    xs = xs.push_right(form);
    Ok(())
  })?;
  Ok(Calcit::List(Arc::new(xs.into())))
}

pub fn preprocess_quasiquote_internal(
  x: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  match x {
    Calcit::List(ys) if ys.is_empty() => Ok(x.to_owned()),
    Calcit::List(ys) => match &ys[0] {
      Calcit::Syntax(CalcitSyntax::MacroInterpolate, _) | &Calcit::Syntax(CalcitSyntax::MacroInterpolateSpread, _) => {
        let mut xs = vec![];
        for y in &**ys {
          let form = preprocess_expr(y, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
          xs.push(form);
        }
        Ok(Calcit::from(xs))
      }
      _ => {
        let mut xs = vec![];
        for y in &**ys {
          xs.push(preprocess_quasiquote_internal(
            y,
            scope_defs,
            scope_types,
            file_ns,
            check_warnings,
            call_stack,
          )?);
        }
        Ok(Calcit::from(xs))
      }
    },
    _ => Ok(x.to_owned()),
  }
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
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Syntax,
      format!(
        "legacy hint-fn clauses are no longer supported ({clauses}); use schema map form like `(hint-fn $ {{}} (:args ...) (:return ...))`"
      ),
      ctx.call_stack,
      error_location,
    ).with_code("E_HINT_FN_LEGACY_CLAUSES"));
  }
  if args.len() == 2 {
    // The two-argument `(hint-fn f schema)` form was removed in 0.32.0 (#2378).
    let target = args.first().expect("two-argument hint has a target");
    let message = match target {
      Calcit::Symbol { sym, .. } => format!(
        "two-argument `hint-fn {sym} schema` was removed in 0.32.0; move the type into the body of the function that defines `{sym}`, as `hint-fn $ Fn …`"
      ),
      _ => "two-argument `hint-fn target schema` was removed in 0.32.0; write `hint-fn $ Fn …` inside the body of the function it describes, and pass that function directly".to_owned(),
    };
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Syntax,
      message,
      "E_LEGACY_HINT_FN_TARGET",
      ctx.call_stack,
      target.get_location(),
    ));
  }
  if args.len() != 1 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!(
          "hint-fn expects one function type such as `hint-fn $ Fn Number (-> String)`; got {} arguments",
          args.len()
        ),
        ctx.call_stack,
        args.first().and_then(Calcit::get_location),
      )
      .with_code("E_HINT_FN_ARITY"),
    );
  }

  // preserve hint-fn for JS codegen or other metadata needs
  let mut ys = vec![Calcit::Syntax(head.to_owned(), Arc::from(head_ns))];
  for a in args {
    reject_retired_any_type_form(a, "hint-fn", ctx.call_stack, a.get_location().or_else(|| ctx.call_location.clone()))?;
    reject_forbidden_nil_type_form(
      a,
      "hint-fn",
      ctx.file_ns,
      ctx.call_stack,
      a.get_location().or_else(|| ctx.call_location.clone()),
    )?;
    ys.push(a.to_owned());
  }

  // The hint is metadata injected into a function body and has no target to refine.
  let lexical_generics = ctx.scope_types.generic_names();
  let hint_form = Calcit::from(ys.clone());
  let resolved_fn_hint = crate::calcit::with_type_annotation_warning_context(format!("{}/hint-fn", ctx.file_ns), || {
    CalcitTypeAnnotation::extract_fn_annotation_from_hint_form_in_scope(&hint_form, &lexical_generics)
  });
  if resolved_fn_hint.is_none() {
    return Err(CalcitErr::use_msg_stack_location(
      CalcitErrKind::Syntax,
      "hint-fn expects a function type: use `hint-fn $ Fn Number (-> String)` (or `hint-fn Async`) in a function body; do not use hint-fn as a callback wrapper",
      ctx.call_stack,
      args.get(args.len() - 1).and_then(Calcit::get_location),
    ).with_code("E_HINT_FN_SHAPE"));
  }
  Ok(hint_form)
}

pub fn preprocess_assert_type(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  preprocess_assert_type_with_obligation(head, head_ns, args, ctx, None)
}

pub(super) fn preprocess_assert_type_with_obligation(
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
      .with_code("E_ASSERT_TYPE_ARITY"),
    );
  }

  let target_raw = args.get(0).unwrap();
  let raw_type_form = args.get(1).unwrap();
  reject_retired_any_type_form(
    raw_type_form,
    "assert-type",
    ctx.call_stack,
    raw_type_form.get_location().or_else(|| ctx.call_location.clone()),
  )?;
  reject_forbidden_nil_type_form(
    raw_type_form,
    "assert-type",
    ctx.file_ns,
    ctx.call_stack,
    raw_type_form.get_location().or_else(|| ctx.call_location.clone()),
  )?;
  let type_form = &desugar_compact_type_form(raw_type_form, ctx)?;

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
  let target_form = preprocess_expr(
    &refreshed_target,
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;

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

  let asserted_target = target_form;
  let lexical_generics = ctx.scope_types.generic_names();
  let asserted_type = resolve_type_form_in_scope(type_form, &asserted_type_form, &lexical_generics, ctx.scope_types);
  let assertion_location = args
    .get(1)
    .and_then(|form| form.get_location())
    .or_else(|| find_preferred_macro_location(ctx.call_stack));
  unknown_type_names::reject_unknown_type_names(
    &assertion_location
      .as_ref()
      .map_or_else(|| ctx.file_ns.to_owned(), |location| format!("{}/{}", location.ns, location.def)),
    "assert-type",
    &asserted_type,
    ctx.file_ns,
    ctx.call_stack,
    assertion_location.clone(),
  )?;
  value_type_aliases::reject_value_type_aliases(
    &assertion_location
      .as_ref()
      .map_or_else(|| ctx.file_ns.to_owned(), |location| format!("{}/{}", location.ns, location.def)),
    "assert-type",
    &asserted_type,
    ctx.file_ns,
    ctx.call_stack,
    assertion_location.clone(),
  )?;
  trait_type_names::reject_trait_type_names(
    &assertion_location
      .as_ref()
      .map_or_else(|| ctx.file_ns.to_owned(), |location| format!("{}/{}", location.ns, location.def)),
    "assert-type",
    &asserted_type,
    ctx.file_ns,
    ctx.call_stack,
    assertion_location.clone(),
  )?;
  object_safety::reject_non_object_safe_dyn_traits(
    &assertion_location
      .as_ref()
      .map_or_else(|| ctx.file_ns.to_owned(), |location| format!("{}/{}", location.ns, location.def)),
    "assert-type",
    &asserted_type,
    ctx.file_ns,
    Some(ctx.scope_types),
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
  if !matches!(
    asserted_type.as_ref(),
    CalcitTypeAnnotation::Unit | CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Nullable(_, _)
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
pub(super) fn is_explicit_dynamic_type_form(form: &Calcit) -> bool {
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

pub(super) fn reject_retired_any_type_form(
  form: &Calcit,
  position: &str,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  fn has_retired_any(form: &Calcit) -> bool {
    match form {
      Calcit::Tag(tag) => tag.ref_str() == "any",
      Calcit::Symbol { sym, .. } => matches!(sym.as_ref(), ":any" | "'any"),
      Calcit::CirruQuote(node) => crate::snapshot::find_legacy_any_in_type(node).is_some(),
      Calcit::Map(map) => map.iter().any(|(key, val)| {
        if matches!(key, Calcit::Tag(tag) if tag.ref_str() == "features") {
          false
        } else {
          has_retired_any(val)
        }
      }),
      Calcit::Enum(enum_value) => enum_value.extra.iter().any(has_retired_any),
      Calcit::List(items) => {
        let skip_feature = matches!(items.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "features")
          || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == ":features");
        if skip_feature {
          return false;
        }
        // In `{}` map literals, `(:key val)` pairs store keys at index 0.
        if items.len() >= 2 && matches!(items.first(), Some(Calcit::Tag(tag)) if tag.ref_str() != "any") && items.get(1).is_some() {
          return items.iter().skip(1).any(has_retired_any);
        }
        items.iter().any(has_retired_any)
      }
      _ => false,
    }
  }
  if let Some(spelling) = find_retired_anonymous_enum_in_calcit(form) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      crate::calcit::type_expr::removed_anonymous_enum_message(&spelling),
      crate::calcit::type_expr::REMOVED_ANONYMOUS_ENUM_ERROR,
      call_stack,
      location.or_else(|| form.get_location()),
    ));
  }
  if !has_retired_any(form) {
    return Ok(());
  }
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "`{position}` uses retired `:any` type alias; write `Dynamic` only for genuinely open boundaries, or use a concrete type / `:generics` type variable",
    ),
    crate::snapshot::LEGACY_TYPE_SYNTAX_CODE,
    call_stack,
    location.or_else(|| form.get_location()),
  ))
}

pub(super) fn reject_forbidden_nil_type_form(
  form: &Calcit,
  position: &str,
  file_ns: &str,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  if is_core_or_replay_ns(file_ns) {
    return Ok(());
  }
  fn has_forbidden_nil_type(form: &Calcit) -> bool {
    match form {
      Calcit::Nil => true,
      Calcit::Tag(tag) => tag.ref_str() == "nil",
      Calcit::Symbol { sym, .. } => matches!(sym.as_ref(), "Nil" | ":nil" | "'Nil" | "'nil" | "nil"),
      Calcit::CirruQuote(node) => crate::snapshot::find_forbidden_nil_in_type(node).is_some(),
      Calcit::Map(map) => map.iter().any(|(key, val)| {
        if matches!(key, Calcit::Tag(tag) if matches!(tag.ref_str(), "features" | "open" | "kind" | "rest" | "guard" | "optional")) {
          false
        } else {
          has_forbidden_nil_type(val)
        }
      }),
      Calcit::Enum(enum_value) => enum_value.extra.iter().any(has_forbidden_nil_type),
      Calcit::List(items) => {
        let skip_clause = matches!(items.first(), Some(Calcit::Tag(tag)) if matches!(tag.ref_str(), "features" | "open"))
          || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), ":features" | ":open"));
        if skip_clause {
          return false;
        }
        if items.len() >= 2 && matches!(items.first(), Some(Calcit::Tag(tag)) if tag.ref_str() != "nil") && items.get(1).is_some() {
          return items.iter().skip(1).any(has_forbidden_nil_type);
        }
        items.iter().any(has_forbidden_nil_type)
      }
      _ => false,
    }
  }
  if !has_forbidden_nil_type(form) {
    return Ok(());
  }
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "`{position}` uses forbidden `Nil` / `:nil` type annotation (0.64.0); use `Option<T>` for absence, `Unit` for no return value, or `JsNullish<T>` at JS FFI boundaries",
    ),
    crate::snapshot::NIL_TYPE_FORBIDDEN_ERROR,
    call_stack,
    location.or_else(|| form.get_location()),
  ))
}

fn find_retired_anonymous_enum_in_calcit(form: &Calcit) -> Option<String> {
  match form {
    Calcit::Tag(tag) if matches!(tag.ref_str(), "enum" | "tuple") => Some(format!(":{}", tag.ref_str())),
    Calcit::Symbol { sym, .. } => {
      let bare = sym.trim_start_matches('\'');
      if matches!(bare, "AnyEnum" | "Enum" | ":enum" | ":tuple") {
        Some(bare.to_owned())
      } else {
        None
      }
    }
    Calcit::CirruQuote(node) => find_retired_anonymous_enum_in_cirru(node),
    Calcit::Map(map) => map.iter().find_map(|(key, val)| {
      if matches!(key, Calcit::Tag(tag) if matches!(tag.ref_str(), "features" | "kind" | "open")) {
        None
      } else {
        find_retired_anonymous_enum_in_calcit(val)
      }
    }),
    Calcit::Enum(enum_value) => {
      if enum_value.sum_type.is_none()
        && let Some(spelling) = find_retired_anonymous_enum_in_calcit(&enum_value.tag)
      {
        Some(spelling)
      } else {
        enum_value.extra.iter().find_map(find_retired_anonymous_enum_in_calcit)
      }
    }
    Calcit::List(items) => {
      let skip_clause = matches!(items.first(), Some(Calcit::Tag(tag)) if matches!(tag.ref_str(), "features" | "kind" | "open"))
        || matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), ":features" | ":kind" | ":open"));
      if skip_clause {
        return None;
      }
      if items.len() >= 2
        && matches!(items.first(), Some(Calcit::Tag(tag)) if !matches!(tag.ref_str(), "enum" | "tuple"))
        && items.get(1).is_some()
      {
        return items.iter().skip(1).find_map(find_retired_anonymous_enum_in_calcit);
      }
      items.iter().find_map(find_retired_anonymous_enum_in_calcit)
    }
    _ => None,
  }
}

fn find_retired_anonymous_enum_in_cirru(node: &Cirru) -> Option<String> {
  match node {
    Cirru::Leaf(s) => {
      let bare = s.trim_start_matches('\'');
      if matches!(bare, "AnyEnum" | "Enum" | ":enum" | ":tuple") {
        Some(bare.to_owned())
      } else {
        None
      }
    }
    Cirru::List(items) => {
      if matches!(items.first(), Some(Cirru::Leaf(head)) if matches!(head.as_ref(), ":features" | ":kind" | ":open")) {
        return None;
      }
      items.iter().find_map(find_retired_anonymous_enum_in_cirru)
    }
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
      .with_code("E_UNSAFE_COERCE_ARITY"),
    );
  }

  super::static_core::check_unsafe_coerce(
    head_ns,
    ctx.file_ns,
    &super::current_compiling_def_name(ctx.file_ns),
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

  let target_form = preprocess_expr(
    args.first().expect("validated unsafe-coerce target"),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;

  let raw_type_form = args.get(1).expect("declared unsafe-coerce type");
  reject_retired_any_type_form(
    raw_type_form,
    "unsafe-coerce",
    ctx.call_stack,
    raw_type_form.get_location().or_else(|| ctx.call_location.clone()),
  )?;
  reject_forbidden_nil_type_form(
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

  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    target_form,
    desugared_type,
  ]))
}

/// `defstruct` quotes each field type once more, so a compact field type reaches
/// `&struct-def:new` as `([] :field (quote (quote …)))`. Swap the inner form for
/// the canonical type code, still quoted, so every backend reads the same data.
pub(super) fn desugar_struct_field_types(args: &CalcitList, ctx: &PreprocessContext) -> Result<CalcitList, CalcitErr> {
  let mut changed = false;
  let mut ys: Vec<Calcit> = Vec::with_capacity(args.len());
  for arg in args.iter() {
    // `([] :field (quote type) default?)`; a trailing default is kept as is.
    if let Calcit::List(entry) = arg
      && (entry.len() == 3 || entry.len() == 4)
      && let Some(Calcit::List(quoted)) = entry.get(2)
      && quoted.len() == 2
      && match quoted.first() {
        Some(Calcit::Syntax(CalcitSyntax::Quote, _)) => true,
        Some(Calcit::Symbol { sym, .. }) => sym.as_ref() == "quote",
        _ => false,
      }
      && let Some(inner) = quoted.get(1)
    {
      let field_form = if crate::calcit::type_expr::desugar_quoted_form(inner).is_some() {
        let canonical = desugar_compact_type_form(inner, ctx)?;
        let mut items: Vec<Calcit> = entry.iter().take(2).cloned().collect();
        items.push(Calcit::from(vec![quoted[0].to_owned(), canonical.clone()]));
        items.extend(entry.iter().skip(3).cloned());
        ys.push(Calcit::from(items));
        changed = true;
        canonical
      } else {
        ys.push(arg.to_owned());
        inner.to_owned()
      };
      reject_retired_any_type_form(
        &field_form,
        "defstruct field",
        ctx.call_stack,
        inner.get_location().or_else(|| ctx.call_location.clone()),
      )?;
      reject_forbidden_nil_type_form(
        &field_form,
        "defstruct field",
        ctx.file_ns,
        ctx.call_stack,
        inner.get_location().or_else(|| ctx.call_location.clone()),
      )?;
      let field_type = resolve_local_type_refs_for_body(
        CalcitTypeAnnotation::parse_type_annotation_form_with_generics(&field_form, &ctx.scope_types.generic_names()),
        ctx.scope_types,
      );
      object_safety::reject_non_object_safe_dyn_traits(
        ctx.file_ns,
        "defstruct field",
        &field_type,
        ctx.file_ns,
        Some(ctx.scope_types),
        ctx.call_stack,
        inner.get_location().or_else(|| ctx.call_location.clone()),
      )?;
    } else {
      ys.push(arg.to_owned());
    }
  }
  Ok(if changed {
    CalcitList::from(ys.as_slice())
  } else {
    args.to_owned()
  })
}

/// Expand a compact type expression, written bare as `List Number` or quoted
/// as `quote $ List Number`, into its canonical form so later passes and
/// backends only see one shape. Other forms are returned as-is.
pub(in crate::runner) fn desugar_compact_type_form(form: &Calcit, ctx: &PreprocessContext) -> Result<Calcit, CalcitErr> {
  match crate::calcit::type_expr::desugar_quoted_form(form).or_else(|| crate::calcit::type_expr::desugar_bare_form(form)) {
    None => Ok(form.to_owned()),
    Some(Ok(canonical)) => Ok(canonical),
    Some(Err(message)) => {
      let (code, formatted) = if message.contains(crate::calcit::type_expr::REMOVED_ANONYMOUS_ENUM_ERROR) {
        (crate::calcit::type_expr::REMOVED_ANONYMOUS_ENUM_ERROR, message)
      } else if message.contains(crate::calcit::type_expr::REMOVED_OPEN_CACHE_ERROR) {
        (crate::calcit::type_expr::REMOVED_OPEN_CACHE_ERROR, message)
      } else {
        ("E_TYPE_EXPR_SYNTAX", format!("invalid compact type expression: {message}"))
      };
      Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        formatted,
        code,
        ctx.call_stack,
        form.get_location().or_else(|| crate::calcit::type_expr::first_location(form)),
      ))
    }
  }
}

/// Desugar a decode or cast target type, reporting a retired `::` / tag
/// spelling as the `W_LEGACY_TYPE_SYNTAX` advisory with its compact form.
/// A tag target such as `:number` carries no location, so the value argument
/// the call or else the enclosing definition locates the advisory then.
pub(in crate::runner) fn desugar_decoder_type_form(
  head: &str,
  args: &CalcitList,
  ctx: &PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let located = |node: &Calcit| node.get_location().or_else(|| crate::calcit::type_expr::first_location(node));
  let form = args.get(1).expect("validated decoder type argument");
  reject_retired_any_type_form(form, head, ctx.call_stack, located(form).or_else(|| ctx.call_location.clone()))?;
  reject_forbidden_nil_type_form(
    form,
    head,
    ctx.file_ns,
    ctx.call_stack,
    located(form).or_else(|| ctx.call_location.clone()),
  )?;
  if should_emit_project_source_lint(ctx.file_ns)
    && let Some(written) = decoder_type_form_to_cirru(form)
    && let Some(compact) = crate::snapshot::migrate_decoder_type_argument(&written)
    && let Some(location) = located(form)
      .or_else(|| args.first().and_then(located))
      .or_else(|| ctx.call_location.clone())
      .or_else(|| {
        ctx
          .call_stack
          .0
          .first()
          .map(|frame| NodeLocation::new(frame.ns.to_owned(), frame.def.to_owned(), Arc::new(vec![])))
      })
  {
    let message = format!(
      "[Error] the `{head}` target type `{}` uses the retired `::`/tag type syntax; write `{}` instead, or run `calcit edit format` to migrate the Snapshot",
      crate::snapshot::render_cirru_inline(&written),
      crate::snapshot::render_cirru_inline(&compact)
    );
    push_advisory(LocatedWarning::new_with_detail(
      message,
      location,
      Some(crate::snapshot::LEGACY_TYPE_SYNTAX_CODE.to_owned()),
      None,
    ));
  }
  desugar_compact_type_form(form, ctx)
}

/// Source spelling of an unprocessed type form: `(quote X)` from a `'X` leaf
/// is printed back as `'X`.
pub(super) fn decoder_type_form_to_cirru(form: &Calcit) -> Option<cirru_parser::Cirru> {
  match form {
    Calcit::List(items) => {
      if items.len() == 2
        && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Quote, _)))
        && let Some(Calcit::Symbol { sym, .. }) = items.get(1)
      {
        return Some(cirru_parser::Cirru::Leaf(format!("'{sym}").into()));
      }
      let mut nodes = Vec::with_capacity(items.len());
      for item in items.iter() {
        nodes.push(decoder_type_form_to_cirru(item)?);
      }
      Some(cirru_parser::Cirru::List(nodes))
    }
    _ => crate::data::cirru::calcit_to_cirru(form).ok(),
  }
}

/// Qualify `alias/Def` and `:refer`-imported names anywhere in an `assert-type`
/// type form, so the short spellings written by `edit format` (#2682), such as
/// `List lib/Task` or a referred union `U`, name the same declaration as the
/// full path. Lexical type names and generics keep their local meaning.
pub(super) fn qualify_assert_type_form(form: &Calcit, file_ns: &str, scope_types: &ScopeTypes) -> Calcit {
  match form {
    Calcit::Symbol { sym, info, location } => {
      let bare = sym.trim_start_matches('\'');
      if scope_types.type_reference(bare).is_some() || scope_types.generic_names().iter().any(|name| name.as_ref() == bare) {
        form.to_owned()
      } else if !bare.contains('/')
        && file_ns != calcit::CORE_NS
        && !CalcitTypeAnnotation::is_builtin_type_symbol_name(bare)
        && program::has_def_code(file_ns, bare)
      {
        // A same-namespace definition such as a union `V` would otherwise be
        // read as a type variable inside `List V`.
        let quote_prefix = if sym.starts_with('\'') { "'" } else { "" };
        Calcit::Symbol {
          sym: Arc::from(format!("{quote_prefix}{file_ns}/{bare}")),
          info: info.to_owned(),
          location: location.to_owned(),
        }
      } else {
        qualify_decoder_type_form(form, file_ns)
      }
    }
    // The head names a type constructor such as `List` or `Fn`, never a
    // user definition, so only the arguments are qualified.
    Calcit::List(items) => Calcit::from(
      items
        .iter()
        .enumerate()
        .map(|(idx, item)| {
          if idx == 0 && matches!(item, Calcit::Symbol { .. }) {
            item.to_owned()
          } else {
            qualify_assert_type_form(item, file_ns, scope_types)
          }
        })
        .collect::<Vec<_>>(),
    ),
    _ => form.to_owned(),
  }
}

/// Qualify namespace-aliased type names (`alias/Def`) inside a decoder type form
/// through the namespace's `:as` imports. The data shape, the static result type
/// and backend codegen all read this form, so an alias, a `:refer` name and a full
/// path must reach the same nominal declaration. Unknown prefixes are kept so the
/// decoder derivation reports them instead of widening to Dynamic.
pub(super) fn qualify_decoder_type_form(form: &Calcit, file_ns: &str) -> Calcit {
  match form {
    Calcit::Symbol { sym, info, location } => {
      let quote_prefix = if sym.starts_with('\'') { "'" } else { "" };
      let bare = sym.trim_start_matches('\'');
      match bare.rsplit_once('/') {
        Some((prefix, _)) if program::lookup_ns_target_in_import(file_ns, prefix).is_none() => return form.to_owned(),
        Some(_) => {}
        // A `:refer`-imported or same-namespace definition has the identity of
        // its declaration, like the schema that names it (#2577). Type slots
        // (`*slot`) and built-in type names such as `String` keep their own meaning.
        None
          if bare.starts_with('*')
            || CalcitTypeAnnotation::is_builtin_type_symbol_name(bare)
            || CalcitTypeAnnotation::canonical_type_symbol_name(bare) == Some("Tuple")
            || (file_ns == calcit::CORE_NS && program::has_def_code(file_ns, bare))
            || (!program::has_def_code(file_ns, bare) && program::lookup_def_target_in_import(file_ns, bare).is_none()) =>
        {
          return form.to_owned();
        }
        None => {}
      }
      match program::resolve_type_name_in_ns(file_ns, bare) {
        Some((ns, def)) => Calcit::Symbol {
          sym: Arc::from(format!("{quote_prefix}{ns}/{def}")),
          info: info.to_owned(),
          location: location.to_owned(),
        },
        None => form.to_owned(),
      }
    }
    Calcit::List(items) => Calcit::from(
      items
        .iter()
        .map(|item| qualify_decoder_type_form(item, file_ns))
        .collect::<Vec<_>>(),
    ),
    _ => form.to_owned(),
  }
}

/// Generated lowerings (for example typed `first` / `nth`) re-preprocess their
/// already lowered receiver, so a decoder form may arrive with its derived
/// decoder handle attached. Keep that handle instead of rejecting the arity (#1745).
pub(super) fn preprocess_lowered_decoder_form(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Option<Calcit>, CalcitErr> {
  if args.len() != 3 {
    return Ok(None);
  }
  let (Some(value), Some(type_form), Some(handle)) = (args.first(), args.get(1), args.get(2)) else {
    return Ok(None);
  };
  if crate::calcit::data_shape::DataShapeGraph::from_calcit_handle(handle).is_none() {
    return Ok(None);
  }
  let value_form = preprocess_expr(
    value,
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  Ok(Some(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    value_form,
    type_form.to_owned(),
    handle.to_owned(),
  ])))
}

pub fn preprocess_parse_cirru_edn_as(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if let Some(lowered) = preprocess_lowered_decoder_form(head, head_ns, args, ctx)? {
    return Ok(lowered);
  }
  if args.len() != 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected a string and a type expression, got {}", args.len()),
        ctx.call_stack,
        args.first().and_then(Calcit::get_location),
      )
      .with_code("E_PARSE_CIRRU_EDN_AS_ARITY"),
    );
  }

  let text_form = preprocess_expr(
    args.first().expect("validated parse-cirru-edn-as text"),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  if let Some(actual) = resolve_type_value(&text_form, ctx.scope_types)
    && !matches!(actual.as_ref(), CalcitTypeAnnotation::String | CalcitTypeAnnotation::Dynamic)
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("{head} expected String input, got {}", actual.to_brief_string()),
      "E_DECODE_INPUT_ARG_TYPE_MISMATCH",
      ctx.call_stack,
      text_form.get_location(),
    ));
  }
  let source_type_form = &desugar_decoder_type_form(head.as_ref(), args, ctx)?;
  let type_form = &qualify_decoder_type_form(source_type_form, ctx.file_ns);
  let target = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]);
  ensure_annotation_slot_representatives(ctx.file_ns, &target, ctx.check_warnings, ctx.call_stack)?;
  let decoder = crate::calcit::data_shape::DataShapeGraph::build(target.as_ref(), ctx.file_ns).map_err(|error| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("{head} cannot derive a decoder: {error}"),
      ctx.call_stack,
      source_type_form
        .get_location()
        .or_else(|| crate::calcit::type_expr::first_location(source_type_form))
        .or_else(|| ctx.call_location.clone())
        .or_else(|| args.first().and_then(Calcit::get_location)),
    )
    .with_code("E_DECODER_DERIVE")
  })?;

  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    text_form,
    type_form.to_owned(),
    decoder.into_calcit_handle(),
  ]))
}

pub fn preprocess_decode_map_as(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if let Some(lowered) = preprocess_lowered_decoder_form(head, head_ns, args, ctx)? {
    return Ok(lowered);
  }
  if args.len() != 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected a value and a type expression, got {}", args.len()),
        ctx.call_stack,
        args.first().and_then(Calcit::get_location),
      )
      .with_code("E_DECODE_MAP_AS_ARITY"),
    );
  }
  let value_form = preprocess_expr(
    args.first().expect("validated decode-map-as value"),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  if let Some(actual) = resolve_type_value(&value_form, ctx.scope_types)
    && actual.as_ref().resolve_to_struct().is_some()
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "{head} expects an undecoded Map/host value, but received the already nominal Struct `{}`. Use the typed Struct directly; decode only at the external data boundary before storing or dispatching it",
        actual.to_brief_string()
      ),
      "E_DECODE_MAP_AS_ALREADY_STRUCT",
      ctx.call_stack,
      value_form.get_location(),
    ));
  }
  let source_type_form = &desugar_decoder_type_form(head.as_ref(), args, ctx)?;
  let type_form = &qualify_decoder_type_form(source_type_form, ctx.file_ns);
  let target = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]);
  ensure_annotation_slot_representatives(ctx.file_ns, &target, ctx.check_warnings, ctx.call_stack)?;
  let decoder = crate::calcit::data_shape::DataShapeGraph::build_open(target.as_ref(), ctx.file_ns).map_err(|error| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("{head} cannot derive a runtime map decoder: {error}"),
      ctx.call_stack,
      source_type_form
        .get_location()
        .or_else(|| crate::calcit::type_expr::first_location(source_type_form))
        .or_else(|| ctx.call_location.clone())
        .or_else(|| args.first().and_then(Calcit::get_location)),
    )
    .with_code("E_DECODER_DERIVE")
  })?;
  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    value_form,
    type_form.to_owned(),
    decoder.into_calcit_handle(),
  ]))
}

/// `encode-map-as value Type` (#2562): the value must already have the
/// declared type; the result is the open shape `decode-map-as` reads back.
pub fn preprocess_encode_map_as(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if let Some(lowered) = preprocess_lowered_decoder_form(head, head_ns, args, ctx)? {
    return Ok(lowered);
  }
  if args.len() != 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected a value and a type expression, got {}", args.len()),
        ctx.call_stack,
        args.first().and_then(Calcit::get_location),
      )
      .with_code("E_ENCODE_MAP_AS_ARITY"),
    );
  }
  let value_form = preprocess_expr(
    args.first().expect("validated encode-map-as value"),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  let source_type_form = &desugar_decoder_type_form(head.as_ref(), args, ctx)?;
  let type_form = &qualify_decoder_type_form(source_type_form, ctx.file_ns);
  let target = CalcitTypeAnnotation::parse_type_annotation_form_with_generics(type_form, &[]);
  ensure_annotation_slot_representatives(ctx.file_ns, &target, ctx.check_warnings, ctx.call_stack)?;
  if type_checking::expression_has_known_mismatch(&value_form, &target, ctx.scope_types) {
    let actual = resolve_type_value(&value_form, ctx.scope_types)
      .map(|actual| actual.to_brief_string())
      .unwrap_or_else(|| "unknown".to_owned());
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "{head} encodes a value of the declared type, but the value has type `{actual}` and the target is `{}`",
        target.to_brief_string()
      ),
      "E_ENCODE_MAP_AS_TYPE_MISMATCH",
      ctx.call_stack,
      value_form.get_location().or_else(|| source_type_form.get_location()),
    ));
  }
  let encoder = crate::calcit::data_shape::DataShapeGraph::build_for_encode(target.as_ref(), ctx.file_ns).map_err(|error| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("{head} cannot derive a runtime map encoder: {error}"),
      ctx.call_stack,
      source_type_form.get_location(),
    )
    .with_code("E_ENCODER_DERIVE")
  })?;
  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    value_form,
    type_form.to_owned(),
    encoder.into_calcit_handle(),
  ]))
}

pub(super) fn is_proven_any_box_type(ty: &CalcitTypeAnnotation) -> bool {
  let mut current = std::borrow::Cow::Borrowed(ty);
  for _ in 0..32 {
    match current.as_ref() {
      CalcitTypeAnnotation::Any => return true,
      CalcitTypeAnnotation::TypeSlot(slot) => {
        let Some(bound) = calcit::resolve_type_slot(slot) else {
          return false;
        };
        current = std::borrow::Cow::Owned(bound.as_ref().clone());
      }
      CalcitTypeAnnotation::TypeRef(..) => {
        let Some(aliased) = current.expand_single_type_alias() else {
          return false;
        };
        current = std::borrow::Cow::Owned(aliased.as_ref().clone());
      }
      _ => return false,
    }
  }
  false
}

/// Preprocess `(any:box expr)` -> `(any:box expr <CompiledAnyTypeId>)`.
/// Rejects open or non-monomorphic inferred types with `E_ANY_OPEN_TYPE`.
pub fn preprocess_any_box(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let value_arg = if args.len() == 2
    && let (Some(first), Some(last)) = (args.first(), args.get(1))
    && calcit::CompiledAnyTypeId::from_calcit_handle(last).is_some()
  {
    first
  } else if args.len() == 1 {
    args.first().expect("validated any:box value")
  } else {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected 1 value argument, got {}", args.len()),
        ctx.call_stack,
        args.first().and_then(Calcit::get_location).or_else(|| ctx.call_location.clone()),
      )
      .with_code("E_ANY_BOX_ARITY"),
    );
  };

  let value_form = preprocess_expr(
    value_arg,
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  let actual_type = resolve_type_value(&value_form, ctx.scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
  ensure_annotation_slot_representatives(ctx.file_ns, &actual_type, ctx.check_warnings, ctx.call_stack)?;
  let type_key = calcit::canonical_type_key(&actual_type, Some(ctx.file_ns)).map_err(|error| {
    CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "{head} cannot box open or non-monomorphic type `{}`: {}",
        actual_type.to_brief_string(),
        error.message
      ),
      error.code,
      ctx.call_stack,
      value_form.get_location().or_else(|| value_arg.get_location()),
    )
  })?;
  let handle = calcit::CompiledAnyTypeId::new(type_key).into_calcit_handle();
  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    value_form,
    handle,
  ]))
}

/// Preprocess `(any:downcast box TargetType)` -> `(any:downcast box TargetType <CompiledAnyTypeId>)`.
/// Requires `box : Any` and a closed monomorphic `TargetType`.
pub fn preprocess_any_downcast(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let (raw_box_arg, source_type_arg, is_lowered) = if args.len() == 3
    && let (Some(b), Some(t), Some(last)) = (args.first(), args.get(1), args.get(2))
    && calcit::CompiledAnyTypeId::from_calcit_handle(last).is_some()
  {
    (b, t, true)
  } else if args.len() == 2 {
    (
      args.first().expect("validated any:downcast box"),
      args.get(1).expect("validated any:downcast target type"),
      false,
    )
  } else {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected an `Any` value and a target type expression, got {}", args.len()),
        ctx.call_stack,
        args.first().and_then(Calcit::get_location).or_else(|| ctx.call_location.clone()),
      )
      .with_code("E_ANY_DOWNCAST_ARITY"),
    );
  };

  let box_form = preprocess_expr(
    raw_box_arg,
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  let box_type = resolve_type_value(&box_form, ctx.scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
  if !is_proven_any_box_type(&box_type) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "{head} expected an `Any` value as its first argument, got `{}`",
        box_type.to_brief_string()
      ),
      "E_ANY_DOWNCAST_RECEIVER",
      ctx.call_stack,
      box_form.get_location().or_else(|| raw_box_arg.get_location()),
    ));
  }

  let type_form = if is_lowered {
    qualify_assert_type_form(source_type_arg, ctx.file_ns, ctx.scope_types)
  } else {
    let desugared = desugar_decoder_type_form(head.as_ref(), args, ctx)?;
    qualify_assert_type_form(&desugared, ctx.file_ns, ctx.scope_types)
  };
  let lexical_generics = ctx.scope_types.generic_names();
  let target = resolve_type_form_in_scope(&type_form, &type_form, &lexical_generics, ctx.scope_types);
  target.validate_applied_type_args().map_err(|error| {
    let code = if error.starts_with("type alias ") {
      unknown_type_names::TYPE_ALIAS_ARITY_ERROR
    } else {
      "E_TYPE_EXPR_SYNTAX"
    };
    CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("{head} target `{}`: {error}", target.to_brief_string()),
      code,
      ctx.call_stack,
      source_type_arg.get_location().or_else(|| box_form.get_location()),
    )
  })?;
  ensure_annotation_slot_representatives(ctx.file_ns, &target, ctx.check_warnings, ctx.call_stack)?;
  let target_location = source_type_arg.get_location().or_else(|| box_form.get_location());
  let target_owner = target_location
    .as_ref()
    .map_or_else(|| ctx.file_ns.to_owned(), |location| format!("{}/{}", location.ns, location.def));
  object_safety::reject_non_object_safe_dyn_traits(
    &target_owner,
    "any:downcast",
    &target,
    ctx.file_ns,
    Some(ctx.scope_types),
    ctx.call_stack,
    target_location,
  )?;
  let type_key = calcit::canonical_type_key(&target, Some(ctx.file_ns)).map_err(|error| {
    CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("{head} target `{}`: {}", target.to_brief_string(), error.message),
      error.code,
      ctx.call_stack,
      source_type_arg.get_location().or_else(|| box_form.get_location()),
    )
  })?;
  let handle = calcit::CompiledAnyTypeId::new(type_key).into_calcit_handle();
  Ok(Calcit::from(vec![
    Calcit::Syntax(head.to_owned(), Arc::from(head_ns)),
    box_form,
    type_form,
    handle,
  ]))
}

pub fn preprocess_assert_traits(
  head: &CalcitSyntax,
  _head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if args.len() < 2 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!(
          "assert-traits expected an expression and one or more trait definitions, got {head} with {} argument(s).",
          args.len()
        ),
        ctx.call_stack,
        args.first().and_then(|node| node.get_location()),
      )
      .with_code("E_ASSERT_TRAITS_ARITY"),
    );
  }

  let target_raw = args.get(0).unwrap();
  let trait_forms = args.iter().skip(1).collect::<Vec<_>>();

  let target_form = preprocess_expr(
    target_raw,
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  let local_opt = match &target_form {
    Calcit::Local(local) => Some(local.to_owned()),
    _ => None,
  };

  let mut trait_defs: Vec<Arc<CalcitTrait>> = vec![];
  let mut fallback_entry: Option<Arc<CalcitTypeAnnotation>> = None;

  for trait_form in trait_forms.iter() {
    let parsed_entry = CalcitTypeAnnotation::parse_type_annotation_form(trait_form);
    if let CalcitTypeAnnotation::Trait(trait_def) = parsed_entry.as_ref() {
      trait_defs.push(trait_def.to_owned());
      continue;
    }

    let resolved = match trait_form {
      Calcit::Symbol { sym, info, .. } => match runner::parse_ns_def(sym) {
        Some((ns_part, def_part)) => lookup_trait_ns_def_for_preprocess(&ns_part, &def_part, ctx.check_warnings, ctx.call_stack)
          .ok()
          .flatten(),
        None => lookup_trait_ns_def_for_preprocess(&info.at_ns, sym, ctx.check_warnings, ctx.call_stack)
          .ok()
          .flatten(),
      },
      Calcit::Import(import) => lookup_trait_ns_def_for_preprocess(&import.ns, &import.def, ctx.check_warnings, ctx.call_stack)
        .ok()
        .flatten(),
      _ => None,
    };

    if let Some(trait_def) = resolved {
      trait_defs.push(trait_def);
    } else if fallback_entry.is_none() {
      fallback_entry = Some(Arc::new(CalcitTypeAnnotation::Custom(Arc::new((*trait_form).to_owned()))));
    }
  }

  let mut assert_target = target_form;

  if let Some(local) = local_opt {
    let existing_entry = ctx.scope_types.get(&local.sym).cloned().or_else(|| {
      if matches!(*local.type_info, CalcitTypeAnnotation::Dynamic) {
        None
      } else {
        Some(local.type_info.clone())
      }
    });

    let resolved_entry = if let Some(existing) = existing_entry.as_ref() {
      let ann = existing.as_ref();
      if !is_dynamic_annotation(ann) && !is_trait_annotation(ann) {
        existing.clone()
      } else if let Some(fallback) = fallback_entry.as_ref() {
        let fallback_ann = fallback.as_ref();
        if !is_dynamic_annotation(fallback_ann) && !is_trait_annotation(fallback_ann) {
          fallback.clone()
        } else if !trait_defs.is_empty() {
          if trait_defs.len() == 1 {
            Arc::new(CalcitTypeAnnotation::Trait(trait_defs.remove(0)))
          } else {
            Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(trait_defs)))
          }
        } else {
          fallback.clone()
        }
      } else if !trait_defs.is_empty() {
        if trait_defs.len() == 1 {
          Arc::new(CalcitTypeAnnotation::Trait(trait_defs.remove(0)))
        } else {
          Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(trait_defs)))
        }
      } else {
        crate::calcit::DYNAMIC_TYPE.clone()
      }
    } else if let Some(fallback) = fallback_entry.as_ref() {
      let fallback_ann = fallback.as_ref();
      if !is_dynamic_annotation(fallback_ann) && !is_trait_annotation(fallback_ann) {
        fallback.clone()
      } else if !trait_defs.is_empty() {
        if trait_defs.len() == 1 {
          Arc::new(CalcitTypeAnnotation::Trait(trait_defs.remove(0)))
        } else {
          Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(trait_defs)))
        }
      } else {
        fallback.clone()
      }
    } else if !trait_defs.is_empty() {
      if trait_defs.len() == 1 {
        Arc::new(CalcitTypeAnnotation::Trait(trait_defs.remove(0)))
      } else {
        Arc::new(CalcitTypeAnnotation::TraitSet(Arc::new(trait_defs)))
      }
    } else {
      crate::calcit::DYNAMIC_TYPE.clone()
    };

    ctx.scope_types.annotate(local.sym.to_owned(), resolved_entry.clone());

    let mut typed_local = local;
    typed_local.type_info = resolved_entry;
    assert_target = Calcit::Local(typed_local);
  }

  let mut assert_expr: Calcit = assert_target;
  for trait_form in trait_forms.iter() {
    let trait_value = preprocess_expr(
      trait_form,
      ctx.scope_defs,
      ctx.scope_types,
      ctx.file_ns,
      ctx.check_warnings,
      ctx.call_stack,
    )?;
    assert_expr = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeAssertTraits), assert_expr, trait_value]);
  }

  Ok(assert_expr)
}
