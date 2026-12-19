use super::super::*;

/// Parameter count of a `fn` literal whose parameters are plain names and
/// whose body declares no signature with `hint-fn`.
pub(in super::super) fn plain_lambda_arity(form: &Calcit) -> Option<usize> {
  lambda_arity(form, false)
}

/// The parameter count of an `fn` literal with plain parameters; with
/// `allow_hint` its body may carry a `hint-fn`.
pub(in super::super) fn lambda_arity(form: &Calcit, allow_hint: bool) -> Option<usize> {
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
    matches!(item, Calcit::List(body) if matches!(body.first(), Some(Calcit::Symbol { sym, .. }) if CalcitSyntax::is_fn_type_head(sym.as_ref()))
      || matches!(body.first(), Some(Calcit::Syntax(CalcitSyntax::HintFn, _))))
  });
  (plain && (allow_hint || !hinted) && items.len() > 2).then_some(parameters.len())
}

/// A lambda bound once may serve several argument types, so a re-check keeps
/// only failures of the values it passes on, such as an argument a typed
/// callee rejects; findings about the body itself, like a pattern that cannot
/// match one call's input, stay with the ordinary check of the binding.
pub(in super::super) fn reports_let_lambda_recheck(code: Option<&str>) -> bool {
  code.is_some_and(|code| code == "E_FN_ARG_TYPE_MISMATCH" || code == "E_CALL_NON_FUNCTION")
}

pub(in super::super) fn let_lambda_call_note(sym: &str, location: Option<NodeLocation>) -> String {
  match location {
    Some(location) => format!(" (with the argument types of the call to `{sym}` at {location})"),
    None => format!(" (with the argument types of a call to `{sym}`)"),
  }
}

thread_local! {
  /// Lambdas whose bodies are being re-checked, to stop a body that calls its
  /// own binding name from re-checking itself.
  pub(in super::super) static RECHECKING_LET_LAMBDAS: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// Re-check a `&let`-bound lambda body with the argument types of one call,
/// like an immediately invoked lambda (#1655). Only diagnostics are kept; the
/// call keeps the body compiled at the binding.
pub(in super::super) fn recheck_let_lambda_call(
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
pub(in super::super) struct DeferredLetLambda {
  // A macro receiving the function as a value may generate multiple distinct calls.
  pub(in super::super) direct_call: bool,
  pub(in super::super) sym: Arc<str>,
  pub(in super::super) placeholder: Arc<CalcitTypeAnnotation>,
  pub(in super::super) lambda: Arc<explicit_open::LetLambda>,
  /// Lexical permissions where the literal is written, not where it is used.
  pub(in super::super) features: Option<Arc<HashSet<EdnTag>>>,
  /// Lexical `(:open ...)` boundary reason where the literal is written.
  pub(in super::super) open_reason: Option<calcit::FnOpenReason>,
  pub(in super::super) resolved: Option<(Calcit, Arc<CalcitTypeAnnotation>)>,
}

thread_local! {
  pub(in super::super) static DEFERRED_LET_LAMBDAS: RefCell<Vec<DeferredLetLambda>> = const { RefCell::new(Vec::new()) };
}

/// Owns one entry of `DEFERRED_LET_LAMBDAS`; dropping it, also on error, removes it.
pub(in super::super) struct DeferredLetLambdaGuard {
  pub(in super::super) index: usize,
}

impl DeferredLetLambdaGuard {
  pub(in super::super) fn push(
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
  pub(in super::super) fn finish(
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

pub(in super::super) fn deferred_let_lambda_index(sym: &str, scope_types: &ScopeTypes) -> Option<usize> {
  let current = scope_types.get(sym)?;
  DEFERRED_LET_LAMBDAS.with(|stack| {
    stack
      .borrow()
      .iter()
      .rposition(|entry| entry.sym.as_ref() == sym && Arc::ptr_eq(&entry.placeholder, current))
  })
}

pub(in super::super) fn has_deferred_let_lambda(sym: &str, scope_types: &ScopeTypes) -> bool {
  DEFERRED_LET_LAMBDAS.with(|stack| !stack.borrow().is_empty()) && deferred_let_lambda_index(sym, scope_types).is_some()
}

/// Compile the deferred lambda where its name is first resolved, with the
/// callback context of that position when it has one, in the binding's scope.
/// A macro can copy the single source use into several places, such as both
/// branches of an `if` whose scopes were split before the first one resolved
/// it; those later places still see the placeholder and get the compiled type.
pub(in super::super) fn resolve_deferred_let_lambda(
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

pub(in super::super) fn compile_let_lambda(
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
pub(in super::super) fn symbol_uses<'a>(forms: impl Iterator<Item = &'a Calcit>, sym: &str) -> (usize, bool) {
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
            .with_code("E_SYNTAX"),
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
            | CalcitTypeAnnotation::Enum(..)
            | CalcitTypeAnnotation::TypeRef(..)
        ) || !type_inference::expr_has_complete_impls(&form, &inferred_type, &body_types);
        body_types.insert(sym.to_owned(), inferred_type);
        if incomplete_impls {
          body_types.mark_incomplete_impls(sym.to_owned());
        }

        Calcit::from(CalcitList::from(&[name, form]))
      }
    }
    Some(a) => {
      return Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Syntax,
          format!("expected binding of a pair, got: {a}"),
          ctx.call_stack,
          a.get_location(),
        )
        .with_code("E_SYNTAX"),
      );
    }
    None => {
      return Err(
        CalcitErr::use_msg_stack(
          CalcitErrKind::Syntax,
          "expected binding of a pair, got nothing".to_owned(),
          ctx.call_stack,
        )
        .with_code("E_SYNTAX"),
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
  } else if let Some(Calcit::List(pair)) = xs.get(1)
    && let (Some(Calcit::Local(local)), Some(init_form)) = (pair.first(), pair.get(1))
    && matches!(local.type_info.as_ref(), CalcitTypeAnnotation::BufList(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Never))
    && let Some(refined) = body_types.get(&local.sym)
    && matches!(refined.as_ref(), CalcitTypeAnnotation::BufList(inner) if !matches!(inner.as_ref(), CalcitTypeAnnotation::Never))
  {
    let mut updated = local.clone();
    updated.type_info = refined.clone();
    xs[1] = Calcit::from(CalcitList::from(&[Calcit::Local(updated), init_form.clone()]));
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
