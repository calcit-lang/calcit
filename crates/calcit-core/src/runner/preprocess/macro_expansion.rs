use super::*;

pub(super) struct EvaluatedMacroExpansion {
  pub(super) code: Calcit,
  pub(super) recur_inputs: Vec<Vec<Calcit>>,
  pub(super) type_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  pub(super) cache_miss: Option<runner::macro_cache::CacheMiss>,
  pub(super) evaluator_gensym_end: Option<usize>,
}

/// Evaluate a macro once without selecting methods in its expansion.
/// The caller retains the macro stack and validates the resulting core code.
pub(super) fn evaluate_macro_expansion(
  info: &CalcitMacro,
  macro_id: &Arc<str>,
  macro_name: &str,
  args: &CalcitList,
  mut type_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  ctx: &PreprocessContext,
) -> Result<EvaluatedMacroExpansion, CalcitErr> {
  let mut current_values = args.to_vec();
  let mut body_scope = CalcitScope::default();
  let frame_checkpoint = body_scope.frame_checkpoint();
  let mut cache_lookup = Some(runner::macro_cache::lookup(
    macro_name,
    macro_id,
    info.signature.as_ref(),
    info.body.as_ref(),
    &current_values,
    ctx.call_location.as_ref(),
    ctx.file_ns,
  ));
  match cache_lookup.as_ref().expect("macro cache lookup") {
    runner::macro_cache::CacheLookup::Hit { .. } => runner::macro_metrics::record_cache_hit(macro_name),
    runner::macro_cache::CacheLookup::Miss { reason, .. } => {
      runner::macro_metrics::record_cache_miss(macro_name, reason, *reason != "cold-call-site")
    }
    runner::macro_cache::CacheLookup::Bypass(reason) => runner::macro_metrics::record_cache_bypass(macro_name, reason),
  }
  let mut cache_miss = None;
  let mut evaluator_gensym_end = None;
  let mut recur_inputs = vec![];
  loop {
    body_scope.restore_frame(frame_checkpoint);
    runner::bind_marked_args(&mut body_scope, &info.args, &current_values, ctx.call_stack)?;
    let code = match cache_lookup.take() {
      Some(runner::macro_cache::CacheLookup::Hit {
        code,
        recur_inputs: cached_inputs,
      }) => {
        for inputs in &cached_inputs {
          type_bindings = validate_macro_call_inputs(
            info.def_ns.as_ref(),
            info.name.as_ref(),
            info.signature.as_ref(),
            &CalcitList::from(inputs.as_slice()),
            ctx.scope_types,
            ctx.call_stack,
            ctx.call_location.clone(),
          )?;
        }
        recur_inputs = cached_inputs;
        code
      }
      lookup => {
        if let Some(runner::macro_cache::CacheLookup::Miss { token, .. }) = lookup {
          cache_miss = Some(token);
        }
        let evaluator_timer = runner::macro_metrics::PhaseTimer::start(macro_name, runner::macro_metrics::MacroMetricPhase::Evaluator);
        let evaluate_body = || {
          with_assertion_proof_policy(false, || {
            runner::evaluate_lines(&info.body.to_vec(), &body_scope, ctx.file_ns, ctx.call_stack)
          })
        };
        let macro_call_location =
          preferred_source_call_location(ctx.call_location.clone(), ctx.call_stack).or_else(|| ctx.call_location.clone());
        let evaluated = runner::macro_capability::with_compile_time_macro_context(
          Arc::from(macro_name),
          info.signature.capabilities.clone(),
          macro_call_location,
          evaluate_body,
        )?;
        evaluator_gensym_end = Some(builtins::meta::current_gensym_index(ctx.file_ns));
        drop(evaluator_timer);
        evaluated
      }
    };
    match code {
      Calcit::Recur(values) => {
        recur_inputs.push(values.clone());
        current_values = values;
        type_bindings = validate_macro_call_inputs(
          info.def_ns.as_ref(),
          info.name.as_ref(),
          info.signature.as_ref(),
          &CalcitList::from(current_values.as_slice()),
          ctx.scope_types,
          ctx.call_stack,
          ctx.call_location.clone(),
        )?;
      }
      code => {
        return Ok(EvaluatedMacroExpansion {
          code,
          recur_inputs,
          type_bindings,
          cache_miss,
          evaluator_gensym_end,
        });
      }
    }
  }
}

/// Keep macro-evaluation temporaries off the recursive ordinary-call path.
#[inline(never)]
pub(super) fn preprocess_macro_call(
  info: &Arc<CalcitMacro>,
  macro_id: &Arc<str>,
  source: &Arc<CalcitList>,
  args: &CalcitList,
  def_name: &str,
  ctx: PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  process_macro_source(info, macro_id, source, args, def_name, ctx, MacroSourcePhase::Check)
}

pub(super) enum MacroSourcePhase<'a> {
  Prepare(&'a mut recursive_inputs::Constraints),
  Check,
}

impl MacroSourcePhase<'_> {
  pub(super) fn process(&mut self, code: &Calcit, ctx: PreprocessContext) -> Result<Calcit, CalcitErr> {
    // A macro in a typed position hands the offer to its expansion.
    let expected = match self {
      Self::Prepare(_) => None,
      Self::Check => tail_context::take_for_current(),
    };
    self.process_expected(code, ctx, expected)
  }

  /// Process `code` as the form that produces the enclosing form's value,
  /// such as a `match` branch body.
  pub(super) fn process_expected(
    &mut self,
    code: &Calcit,
    ctx: PreprocessContext,
    expected: Option<tail_context::Expected>,
  ) -> Result<Calcit, CalcitErr> {
    match self {
      Self::Prepare(constraints) => recursive_inputs::prepare_expression(code, ctx, constraints),
      Self::Check => {
        let _tail = tail_context::TailScope::offer(expected);
        preprocess_expr(
          code,
          ctx.scope_defs,
          ctx.scope_types,
          ctx.file_ns,
          ctx.check_warnings,
          ctx.call_stack,
        )
      }
    }
  }
}

#[inline(never)]
pub(super) fn process_macro_source(
  info: &Arc<CalcitMacro>,
  macro_id: &Arc<str>,
  source: &Arc<CalcitList>,
  args: &CalcitList,
  def_name: &str,
  ctx: PreprocessContext,
  mut phase: MacroSourcePhase,
) -> Result<Calcit, CalcitErr> {
  let (replay_scope, retained) = source_replay::Scope::enter_macro(source, macro_id, info);
  let definition = retained
    .as_ref()
    .map(|retained| retained.definition.clone())
    .unwrap_or_else(|| info.clone());
  let info = definition.as_ref();
  let macro_name = format!("{}/{}", info.def_ns, info.name);
  let is_user_macro = !calcit::is_bundled_core_ns(info.def_ns.as_ref());
  let macro_call_site = ctx
    .call_location
    .clone()
    .or_else(|| derive_list_call_expr_location(source))
    .or_else(|| preferred_source_call_location(None, ctx.call_stack));
  if retained.is_none() {
    runner::macro_metrics::record_expansion(&macro_name, info.signature.as_ref());
  }
  let mut macro_type_bindings = validate_macro_call_inputs(
    info.def_ns.as_ref(),
    info.name.as_ref(),
    info.signature.as_ref(),
    args,
    ctx.scope_types,
    ctx.call_stack,
    macro_call_site.clone(),
  )?;
  validate_macro_args_arity(
    info.def_ns.as_ref(),
    info.name.as_ref(),
    info.args.as_ref(),
    args,
    ctx.call_stack,
    macro_call_site.clone(),
  )?;

  reject_legacy_trait_method_tag_syntax(info, args, ctx.file_ns, def_name, ctx.call_stack)?;
  // External-object traits are host handle types, so their members name the
  // trait itself as the receiver; they keep that shape.
  if info.def_ns.as_ref() == calcit::CORE_NS
    && info.name.as_ref() == "deftrait"
    && !macro_name_is_external_object(info, ctx.file_ns, def_name)
    && !args.iter().any(|item| matches!(item, Calcit::Tag(tag) if tag.ref_str() == "ffi"))
  {
    trait_type_names::check_deftrait_self_contract(args, ctx.file_ns, ctx.call_stack)?;
  }
  if info.def_ns.as_ref() == calcit::CORE_NS && info.name.as_ref() == "deftype" {
    let body = match args.get(1) {
      Some(Calcit::List(clause)) if matches!(clause.first(), Some(Calcit::Tag(tag)) if tag.ref_str() == "generics") => args.get(2),
      other => other,
    };
    if let Some(body) = body {
      special_forms::reject_retired_any_type_form(
        body,
        "deftype",
        ctx.call_stack,
        body.get_location().or_else(|| ctx.call_location.clone()),
      )?;
      special_forms::reject_forbidden_nil_type_form(
        body,
        "deftype",
        ctx.file_ns,
        ctx.call_stack,
        body.get_location().or_else(|| ctx.call_location.clone()),
      )?;
    }
  }
  if info.def_ns.as_ref() == calcit::CORE_NS && info.name.as_ref() == "defimpl" && !calcit::is_bundled_core_ns(ctx.file_ns) {
    reject_legacy_defimpl_name(
      args,
      ctx.scope_defs,
      ctx.scope_types,
      ctx.file_ns,
      ctx.call_stack,
      ctx.call_location.clone(),
    )?;
  }
  reject_cond_without_default(info, args, ctx.call_location.clone(), ctx.call_stack)?;

  let code = Calcit::List(source.clone());
  let next_stack = ctx.call_stack.extend_owned(
    Arc::clone(&info.def_ns),
    Arc::clone(&info.name),
    StackKind::Macro,
    code,
    args.to_vec(),
  );

  let native_lowered = if let Some(retained) = retained.as_ref().filter(|retained| retained.native_lowered) {
    Some(retained.code.clone())
  } else if retained.is_none() && native_macros::is_bundled_core_macro(info) {
    native_macros::try_lower_core_macro(info.name.as_ref(), args, ctx.file_ns)
  } else {
    None
  };
  if let Some(lowered) = native_lowered {
    if retained.is_none() {
      replay_scope.retain_native_expansion(&lowered);
      runner::macro_metrics::record_native_fast_path(&macro_name);
    }
    let _post_preprocess_timer =
      runner::macro_metrics::PhaseTimer::start(&macro_name, runner::macro_metrics::MacroMetricPhase::PostPreprocess);
    let processed = phase
      .process(
        &lowered,
        PreprocessContext {
          scope_defs: ctx.scope_defs,
          scope_types: ctx.scope_types,
          file_ns: ctx.file_ns,
          check_warnings: ctx.check_warnings,
          call_stack: &next_stack,
          call_location: ctx.call_location.clone(),
        },
      )
      .map_err(|mut error| {
        if error.location.is_none()
          && let Some(site) = ctx.call_location.clone().or_else(|| derive_list_call_expr_location(source))
        {
          error.location = Some(Arc::new(site));
        }
        error
      })?;
    if matches!(phase, MacroSourcePhase::Check) {
      validate_macro_expansion_result(
        info.name.as_ref(),
        info.signature.as_ref(),
        (&lowered, &processed),
        ctx.scope_types,
        macro_type_bindings,
        &next_stack,
        ctx.call_location,
      )?;
    }
    return Ok(processed);
  }

  let expansion = if let Some(retained) = retained {
    for inputs in &retained.recur_inputs {
      macro_type_bindings = validate_macro_call_inputs(
        info.def_ns.as_ref(),
        info.name.as_ref(),
        info.signature.as_ref(),
        &CalcitList::from(inputs.as_slice()),
        ctx.scope_types,
        &next_stack,
        ctx.call_location.clone(),
      )?;
    }
    EvaluatedMacroExpansion {
      code: retained.code,
      recur_inputs: retained.recur_inputs,
      type_bindings: macro_type_bindings,
      cache_miss: None,
      evaluator_gensym_end: None,
    }
  } else {
    evaluate_macro_expansion(
      info,
      macro_id,
      &macro_name,
      args,
      macro_type_bindings,
      &PreprocessContext {
        scope_defs: ctx.scope_defs,
        scope_types: ctx.scope_types,
        file_ns: ctx.file_ns,
        check_warnings: ctx.check_warnings,
        call_stack: &next_stack,
        call_location: macro_call_site.clone(),
      },
    )
    .map_err(|mut error| {
      attach_macro_provenance_to_error(&mut error, &macro_name, macro_call_site.as_ref(), is_user_macro);
      error
    })?
  };
  replay_scope.retain_expansion(&expansion.code, &expansion.recur_inputs);
  let local_cache_commit = replay_scope.retain_cache_commit(
    expansion
      .cache_miss
      .map(|token| (token, expansion.evaluator_gensym_end.expect("evaluated macro gensym boundary"))),
  );
  let _post_preprocess_timer =
    runner::macro_metrics::PhaseTimer::start(&macro_name, runner::macro_metrics::MacroMetricPhase::PostPreprocess);
  let defimpl_context = if matches!(phase, MacroSourcePhase::Check)
    && info.def_ns.as_ref() == calcit::CORE_NS
    && info.name.as_ref() == "defimpl"
    && !calcit::is_bundled_core_ns(ctx.file_ns)
  {
    resolve_defimpl_method_context(args, ctx.scope_defs, ctx.scope_types, ctx.file_ns)
  } else {
    None
  };
  let _defimpl_scope = defimpl_context.map(|context| DefimplContextScope::enter(Some(context)));
  let macro_expansion_before_type = if matches!(phase, MacroSourcePhase::Check) && post_lowering::enabled() {
    match &info.signature.expansion {
      MacroExpansionType::Expr(expected) => {
        let fixed_inputs = info.signature.required_inputs.len() + info.signature.optional_inputs.len();
        let tail_polymorphic_rest = is_tail_polymorphic_rest_input(&info.signature);
        let macro_generics: HashSet<&Arc<str>> = info.signature.generics.iter().collect();
        let mut matched_macro_vars: HashSet<Arc<str>> = expansion.type_bindings.keys().cloned().collect();
        for (idx, arg) in args.iter().enumerate() {
          if tail_polymorphic_rest && idx >= fixed_inputs && idx + 1 < args.len() {
            continue;
          }
          if let Some(MacroSyntaxType::Expr(param)) = macro_input_contract(&info.signature, idx)
            && infer_type_from_expr(arg, ctx.scope_types).is_some_and(|ty| !matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic))
          {
            for v in info.signature.generics.iter() {
              if param.any_component(|item| matches!(item, CalcitTypeAnnotation::TypeVar(name) if name == v)) {
                matched_macro_vars.insert(v.clone());
              }
            }
          }
        }
        let has_unbound_macro_var = expected.any_component(|annotation| {
          matches!(annotation, CalcitTypeAnnotation::TypeVar(name) if macro_generics.contains(name) && !matched_macro_vars.contains(name))
        });
        let resolved_expected = expected.substitute_type_vars(&expansion.type_bindings);
        let has_open_or_deferred_expr_input = args.iter().enumerate().any(|(idx, arg)| {
          if tail_polymorphic_rest && idx >= fixed_inputs && idx + 1 < args.len() {
            return false;
          }
          let Some(MacroSyntaxType::Expr(param)) = macro_input_contract(&info.signature, idx) else {
            return false;
          };
          if matches!(param.as_ref(), CalcitTypeAnnotation::Dynamic) {
            return false;
          }
          match infer_type_from_expr(arg, ctx.scope_types) {
            Some(actual) => {
              matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic)
                || (matches!(param.as_ref(), CalcitTypeAnnotation::Bool)
                  && core_condition_macro_defers_bool_input(info.def_ns.as_ref(), info.name.as_ref())
                  && !matches!(actual.as_ref(), CalcitTypeAnnotation::Bool))
            }
            None => true,
          }
        });
        if !matches!(resolved_expected.as_ref(), CalcitTypeAnnotation::Dynamic)
          && !has_unbound_macro_var
          && !has_open_or_deferred_expr_input
        {
          Some(resolved_expected)
        } else {
          None
        }
      }
      _ => None,
    }
  } else {
    None
  };
  let warnings_start = ctx.check_warnings.borrow().len();
  let processed_result = phase.process(
    &expansion.code,
    PreprocessContext {
      scope_defs: ctx.scope_defs,
      scope_types: ctx.scope_types,
      file_ns: ctx.file_ns,
      check_warnings: ctx.check_warnings,
      call_stack: &next_stack,
      call_location: ctx.call_location.clone(),
    },
  );
  if matches!(phase, MacroSourcePhase::Check) && is_user_macro {
    for warning in ctx.check_warnings.borrow_mut().iter_mut().skip(warnings_start) {
      attach_macro_provenance_to_warning(warning, &macro_name, macro_call_site.as_ref());
    }
  }
  let processed = match processed_result {
    Ok(processed) => processed,
    Err(mut error) => {
      attach_macro_provenance_to_error(&mut error, &macro_name, macro_call_site.as_ref(), is_user_macro);
      return Err(error);
    }
  };
  if let Some(before_type) = macro_expansion_before_type {
    post_lowering::record_rewrite_with_expected_type(
      post_lowering::RewriteOrigin::MacroExpansion,
      || Calcit::List(source.clone()),
      before_type,
      &processed,
      ctx.scope_types,
      ctx.call_location.clone(),
    );
  }
  validate_macro_expansion_result(
    info.name.as_ref(),
    info.signature.as_ref(),
    (&expansion.code, &processed),
    ctx.scope_types,
    expansion.type_bindings,
    &next_stack,
    macro_call_site.clone(),
  )
  .map_err(|mut error| {
    attach_macro_provenance_to_error(&mut error, &macro_name, macro_call_site.as_ref(), is_user_macro);
    error
  })?;
  if matches!(phase, MacroSourcePhase::Check)
    && let Some((token, gensym_end)) = replay_scope.take_cache_commit().or(local_cache_commit)
  {
    runner::macro_cache::store(token, &expansion.code, &expansion.recur_inputs, gensym_end);
  }
  Ok(processed)
}

pub(super) fn format_macro_provenance_note(macro_name: &str, call_site: Option<&NodeLocation>) -> String {
  match call_site {
    Some(location) => format!(" (expanded from macro `{macro_name}` at {location})"),
    None => format!(" (expanded from macro `{macro_name}`)"),
  }
}

pub(super) fn attach_macro_provenance_to_warning(warning: &mut LocatedWarning, macro_name: &str, call_site: Option<&NodeLocation>) {
  let marker = format!("expanded from macro `{macro_name}`");
  if !warning.message().contains(&marker) {
    warning.append_message(&format_macro_provenance_note(macro_name, call_site));
  }
}

pub(super) fn attach_macro_provenance_to_error(
  error: &mut CalcitErr,
  macro_name: &str,
  call_site: Option<&NodeLocation>,
  is_user_macro: bool,
) {
  if error.location.is_none()
    && let Some(location) = call_site
  {
    error.location = Some(Arc::new(location.clone()));
  }
  if is_user_macro {
    let marker = format!("expanded from macro `{macro_name}`");
    if !error.msg.contains(&marker) {
      error.msg.push_str(&format_macro_provenance_note(macro_name, call_site));
    }
  }
}
