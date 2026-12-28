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
    info,
    macro_id,
    macro_name,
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
  if !info.signature.is_cache_eligible() {
    crate::disk_cache::mark_namespace_tainted(ctx.file_ns);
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
    let warnings_start = ctx.check_warnings.borrow().len();
    let processed_result = phase.process(
      &lowered,
      PreprocessContext {
        scope_defs: ctx.scope_defs,
        scope_types: ctx.scope_types,
        file_ns: ctx.file_ns,
        check_warnings: ctx.check_warnings,
        call_stack: &next_stack,
        call_location: ctx.call_location.clone(),
      },
    );
    if matches!(phase, MacroSourcePhase::Check) && ctx.check_warnings.borrow().len() > warnings_start {
      for warning in ctx.check_warnings.borrow_mut().iter_mut().skip(warnings_start) {
        recover_core_macro_synthetic_warning_location(warning, macro_call_site.as_ref());
      }
    }
    let processed = match processed_result {
      Ok(processed) => processed,
      Err(mut error) => {
        if error_owned_by_macro_expansion(&error, info) {
          attach_macro_provenance_to_error(&mut error, &macro_name, macro_call_site.as_ref(), false);
        }
        return Err(error);
      }
    };
    if matches!(phase, MacroSourcePhase::Check) {
      validate_macro_expansion_result(
        info.name.as_ref(),
        info.signature.as_ref(),
        (&lowered, &processed),
        ctx.scope_types,
        macro_type_bindings,
        &next_stack,
        macro_call_site.or(ctx.call_location),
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
  if matches!(phase, MacroSourcePhase::Check) && ctx.check_warnings.borrow().len() > warnings_start {
    for warning in ctx.check_warnings.borrow_mut().iter_mut().skip(warnings_start) {
      if is_user_macro {
        if warning_owned_by_macro_expansion(warning, info, &expansion.code, macro_call_site.as_ref()) {
          attach_macro_provenance_to_warning(warning, &macro_name, macro_call_site.as_ref());
        }
      } else {
        recover_core_macro_synthetic_warning_location(warning, macro_call_site.as_ref());
      }
    }
  }
  let processed = match processed_result {
    Ok(processed) => processed,
    Err(mut error) => {
      if error_owned_by_macro_expansion(&error, info) {
        attach_macro_provenance_to_error(&mut error, &macro_name, macro_call_site.as_ref(), is_user_macro);
      }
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

fn format_macro_provenance_note_with_template(
  macro_name: &str,
  call_site: Option<&NodeLocation>,
  replaced_template: Option<&NodeLocation>,
) -> String {
  match (call_site, replaced_template) {
    (Some(location), Some(template)) => {
      format!(" (expanded from macro `{macro_name}` at {location}, template {template})")
    }
    _ => format_macro_provenance_note(macro_name, call_site),
  }
}

fn is_valid_macro_call_site(site: &NodeLocation) -> bool {
  if site.ns.is_empty() || is_placeholder_def_name(site.def.as_ref()) || site.coord.is_empty() {
    return false;
  }
  builtins::meta::CURRENT_COMPILING_DEF.with(|cell| {
    let borrowed = cell.borrow();
    let Some(full) = borrowed.as_deref() else {
      return true;
    };
    let Some((ns, def)) = full.split_once('/') else {
      return true;
    };
    if is_placeholder_def_name(def) {
      return true;
    }
    site.ns.as_ref() == ns && site.def.as_ref() == def
  })
}

fn is_active_compiling_caller_location(location: &NodeLocation) -> bool {
  if location.ns.is_empty() || is_placeholder_def_name(location.def.as_ref()) || location.coord.is_empty() {
    return false;
  }
  builtins::meta::CURRENT_COMPILING_DEF.with(|cell| {
    let borrowed = cell.borrow();
    let Some(full) = borrowed.as_deref() else {
      return false;
    };
    let Some((ns, def)) = full.split_once('/') else {
      return false;
    };
    !is_placeholder_def_name(def) && location.ns.as_ref() == ns && location.def.as_ref() == def
  })
}

fn should_promote_to_macro_call_site(current: Option<&NodeLocation>, site: &NodeLocation) -> bool {
  if !is_valid_macro_call_site(site) {
    return false;
  }
  let Some(loc) = current else {
    return true;
  };
  if loc.ns.is_empty() || is_placeholder_def_name(loc.def.as_ref()) || loc.coord.is_empty() {
    return true;
  }
  if loc.ns == site.ns && loc.def == site.def {
    return false;
  }
  if is_active_compiling_caller_location(loc) && !is_active_compiling_caller_location(site) {
    return false;
  }
  true
}

fn non_synthetic_template_location(loc: &NodeLocation) -> Option<NodeLocation> {
  (!loc.ns.is_empty() && !is_placeholder_def_name(loc.def.as_ref()) && !loc.coord.is_empty()).then(|| loc.clone())
}

fn calcit_contains_def_location(value: &Calcit, target_ns: &str, target_def: &str) -> bool {
  match value {
    Calcit::List(items) => items.iter().any(|item| calcit_contains_def_location(item, target_ns, target_def)),
    Calcit::Recur(items) => items.iter().any(|item| calcit_contains_def_location(item, target_ns, target_def)),
    _ => value
      .get_location()
      .is_some_and(|loc| loc.ns.as_ref() == target_ns && loc.def.as_ref() == target_def),
  }
}

fn warning_owned_by_macro_expansion(
  warning: &LocatedWarning,
  info: &CalcitMacro,
  expanded_code: &Calcit,
  call_site: Option<&NodeLocation>,
) -> bool {
  let loc = warning.location();
  if loc.ns.is_empty() || is_placeholder_def_name(loc.def.as_ref()) || loc.coord.is_empty() {
    return true;
  }
  if loc.ns == info.def_ns && loc.def == info.name {
    return true;
  }
  if call_site.is_some_and(|site| loc.ns == site.ns && loc.def == site.def) || is_active_compiling_caller_location(loc) {
    return true;
  }
  calcit_contains_def_location(expanded_code, &loc.ns, &loc.def)
}

fn error_owned_by_macro_expansion(error: &CalcitErr, info: &CalcitMacro) -> bool {
  let Some(loc) = error.location.as_deref() else {
    return true;
  };
  if loc.ns.is_empty() || is_placeholder_def_name(loc.def.as_ref()) || loc.coord.is_empty() {
    return true;
  }
  if loc.ns == info.def_ns && loc.def == info.name {
    return true;
  }
  if !is_active_compiling_caller_location(loc)
    && error
      .stack
      .as_list()
      .iter()
      .any(|frame| frame.kind == StackKind::Fn && frame.ns == loc.ns && frame.def == loc.def)
  {
    return false;
  }
  true
}

fn recover_core_macro_synthetic_warning_location(warning: &mut LocatedWarning, call_site: Option<&NodeLocation>) {
  let Some(site) = call_site.filter(|site| is_valid_macro_call_site(site)) else {
    return;
  };
  let loc = warning.location();
  if loc.ns.is_empty()
    || is_placeholder_def_name(loc.def.as_ref())
    || (loc.coord.is_empty() && loc.ns == site.ns && loc.def == site.def)
  {
    warning.set_location(site.clone());
  }
}

pub(super) fn recover_macro_warning_location(warning: &mut LocatedWarning, call_site: Option<&NodeLocation>) -> Option<NodeLocation> {
  let site = call_site?;
  if should_promote_to_macro_call_site(Some(warning.location()), site) {
    let replaced = non_synthetic_template_location(warning.location());
    warning.set_location(site.clone());
    replaced
  } else {
    None
  }
}

pub(super) fn attach_macro_provenance_to_warning(warning: &mut LocatedWarning, macro_name: &str, call_site: Option<&NodeLocation>) {
  let replaced_template = recover_macro_warning_location(warning, call_site);
  let marker = format!("expanded from macro `{macro_name}`");
  if !warning.message().contains(&marker) {
    warning.append_message(&format_macro_provenance_note_with_template(
      macro_name,
      call_site,
      replaced_template.as_ref(),
    ));
  }
}

pub(super) fn attach_macro_provenance_to_error(
  error: &mut CalcitErr,
  macro_name: &str,
  call_site: Option<&NodeLocation>,
  is_user_macro: bool,
) {
  let mut replaced_template = None;
  if let Some(site) = call_site
    && should_promote_to_macro_call_site(error.location.as_deref(), site)
  {
    replaced_template = error.location.as_deref().and_then(non_synthetic_template_location);
    error.location = Some(Arc::new(site.clone()));
  }
  if is_user_macro {
    let marker = format!("expanded from macro `{macro_name}`");
    if !error.msg.contains(&marker) {
      error.msg.push_str(&format_macro_provenance_note_with_template(
        macro_name,
        call_site,
        replaced_template.as_ref(),
      ));
    }
  }
}

/// Result of targeted macro expansion inspection for CLI tooling (`tree show --expanded`, `query def --expanded`).
#[derive(Debug, Clone, PartialEq)]
pub struct MacroExpansionInspection {
  pub expanded: cirru_parser::Cirru,
  pub changed: bool,
  pub expansion_steps: usize,
  pub macros_applied: Vec<String>,
}

const MAX_INSPECTION_EXPANSION_STEPS: usize = 1024;

struct InspectionState {
  expansion_steps: usize,
  macros_applied: Vec<String>,
  check_warnings: RefCell<Vec<LocatedWarning>>,
  call_stack: CallStackList,
}

fn collect_param_bindings(params_node: &Calcit, target: &mut HashSet<Arc<str>>) {
  if let Calcit::List(items) = params_node {
    for item in items.iter() {
      if let Calcit::Symbol { sym, .. } = item
        && !matches!(sym.as_ref(), "&" | "?")
      {
        target.insert(Arc::clone(sym));
      }
    }
  }
}

fn collect_pattern_bindings(pattern_node: &Calcit, target: &mut HashSet<Arc<str>>) {
  match pattern_node {
    Calcit::Symbol { sym, .. } => {
      if !sym.starts_with(|c: char| c.is_ascii_uppercase()) && !matches!(sym.as_ref(), "_" | "&") {
        target.insert(Arc::clone(sym));
      }
    }
    Calcit::List(items) => {
      for item in items.iter() {
        collect_pattern_bindings(item, target);
      }
    }
    _ => {}
  }
}

fn extract_syntax_head(head: &Calcit, locals: &HashSet<Arc<str>>) -> Option<CalcitSyntax> {
  match head {
    Calcit::Syntax(syntax, _) => Some(*syntax),
    Calcit::Symbol { sym, .. } if !locals.contains(sym) && CalcitSyntax::is_valid(sym) => sym.parse::<CalcitSyntax>().ok(),
    _ => None,
  }
}

fn lookup_macro_for_inspection(target_ns: &str, target_def: &str, state: &InspectionState) -> Result<Option<Arc<CalcitMacro>>, String> {
  // Fast pre-check: only compile/resolve definitions whose source root is `defmacro`.
  // This avoids failing when inspecting a form that references an unrelated function with type errors.
  let Some(source_code) = program::lookup_def_code(target_ns, target_def) else {
    return Ok(None);
  };
  let is_defmacro = matches!(
    &source_code,
    Calcit::List(forms) if matches!(forms.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro")
  );
  if !is_defmacro {
    return Ok(None);
  }
  ensure_ns_def_compiled(target_ns, target_def, &state.check_warnings, &state.call_stack)
    .map_err(|err| format!("Failed to compile macro `{target_ns}/{target_def}`: {}", err.msg))?;
  match program::resolve_compiled_executable_def(target_ns, target_def, &state.call_stack)
    .map_err(|err| format!("Failed to resolve macro `{target_ns}/{target_def}`: {err:?}"))?
  {
    Some(Calcit::Macro { info, .. }) => Ok(Some(info)),
    _ => Ok(None),
  }
}

fn resolve_macro_head_for_inspection(
  head: &Calcit,
  file_ns: &str,
  locals: &HashSet<Arc<str>>,
  state: &InspectionState,
) -> Result<Option<Arc<CalcitMacro>>, String> {
  match head {
    Calcit::Macro { info, .. } => Ok(Some(Arc::clone(info))),
    Calcit::Import(CalcitImport { ns, def, .. }) => lookup_macro_for_inspection(ns, def, state),
    Calcit::Symbol { sym, info, .. } => {
      if locals.contains(sym) || CalcitSyntax::is_valid(sym) {
        return Ok(None);
      }
      if let Some((ns_alias, def_part)) = runner::parse_ns_def(sym) {
        if ns_alias.as_ref() == "js" {
          return Ok(None);
        }
        let target_ns = program::lookup_ns_target_in_import(&info.at_ns, &ns_alias)
          .or_else(|| program::lookup_ns_target_in_import(file_ns, &ns_alias))
          .unwrap_or(ns_alias);
        return lookup_macro_for_inspection(&target_ns, &def_part, state);
      }
      if CalcitProc::parse_source_proc(sym).is_some() {
        return Ok(None);
      }
      let def_ns = &info.at_ns;
      if *sym == info.at_def {
        return lookup_macro_for_inspection(def_ns, sym, state);
      }
      if program::has_def_code(calcit::CORE_NS, sym) {
        return lookup_macro_for_inspection(calcit::CORE_NS, sym, state);
      }
      if program::has_def_code(def_ns, sym) {
        return lookup_macro_for_inspection(def_ns, sym, state);
      }
      if let Some(target_ns) = program::lookup_def_target_in_import(def_ns, sym) {
        return lookup_macro_for_inspection(&target_ns, sym, state);
      }
      if def_ns.as_ref() != file_ns {
        if program::has_def_code(file_ns, sym) {
          return lookup_macro_for_inspection(file_ns, sym, state);
        }
        if let Some(target_ns) = program::lookup_def_target_in_import(file_ns, sym) {
          return lookup_macro_for_inspection(&target_ns, sym, state);
        }
      }
      Ok(None)
    }
    _ => Ok(None),
  }
}

fn expand_single_macro_step(info: &CalcitMacro, args: &CalcitList, file_ns: &str, state: &InspectionState) -> Result<Calcit, String> {
  let macro_name = format!("{}/{}", info.def_ns, info.name);
  if native_macros::is_bundled_core_macro(info)
    && let Some(lowered) = native_macros::try_lower_core_macro(info.name.as_ref(), args, file_ns)
  {
    return Ok(lowered);
  }
  let mut current_values = args.to_vec();
  let mut body_scope = CalcitScope::default();
  let frame_checkpoint = body_scope.frame_checkpoint();
  loop {
    body_scope.restore_frame(frame_checkpoint);
    runner::bind_marked_args(&mut body_scope, &info.args, &current_values, &state.call_stack)
      .map_err(|err| format!("Failed to bind arguments for macro `{macro_name}`: {}", err.msg))?;
    let evaluated = runner::macro_capability::with_compile_time_macro_context(
      Arc::from(macro_name.as_str()),
      info.signature.capabilities.clone(),
      None,
      || {
        with_assertion_proof_policy(false, || {
          runner::evaluate_lines(&info.body.to_vec(), &body_scope, file_ns, &state.call_stack)
        })
      },
    )
    .map_err(|err| format!("Failed to expand macro `{macro_name}`: {}", err.msg))?;
    match evaluated {
      Calcit::Recur(next_values) => {
        current_values = next_values;
      }
      other => return Ok(other),
    }
  }
}

fn expand_calcit_node_for_inspection(
  node: &Calcit,
  file_ns: &str,
  locals: &HashSet<Arc<str>>,
  state: &mut InspectionState,
) -> Result<Calcit, String> {
  let Calcit::List(items) = node else {
    return Ok(node.clone());
  };
  if items.is_empty() {
    return Ok(node.clone());
  }

  let head = &items[0];
  if let Some(syntax) = extract_syntax_head(head, locals) {
    match syntax {
      CalcitSyntax::Quote | CalcitSyntax::Quasiquote | CalcitSyntax::HintFn | CalcitSyntax::AssertType | CalcitSyntax::AssertTraits => {
        return Ok(node.clone());
      }
      CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::Defmacro => {
        let mut child_locals = locals.clone();
        if let Some(params) = items.get(2) {
          collect_param_bindings(params, &mut child_locals);
        }
        let mut out = Vec::with_capacity(items.len());
        for (idx, item) in items.iter().enumerate() {
          if idx < 3 {
            out.push(item.clone());
          } else {
            out.push(expand_calcit_node_for_inspection(item, file_ns, &child_locals, state)?);
          }
        }
        return Ok(Calcit::from(CalcitList::Vector(out)));
      }
      CalcitSyntax::CoreLet => {
        let mut out = Vec::with_capacity(items.len());
        out.push(head.clone());
        let mut child_locals = locals.clone();
        if let Some(binding_node) = items.get(1) {
          if let Calcit::List(binding) = binding_node
            && binding.len() == 2
          {
            let expanded_val = expand_calcit_node_for_inspection(&binding[1], file_ns, locals, state)?;
            if let Calcit::Symbol { sym, .. } = &binding[0] {
              child_locals.insert(Arc::clone(sym));
            }
            out.push(Calcit::from(CalcitList::Vector(vec![binding[0].clone(), expanded_val])));
          } else {
            out.push(expand_calcit_node_for_inspection(binding_node, file_ns, locals, state)?);
          }
        }
        for item in items.iter().skip(2) {
          out.push(expand_calcit_node_for_inspection(item, file_ns, &child_locals, state)?);
        }
        return Ok(Calcit::from(CalcitList::Vector(out)));
      }
      CalcitSyntax::Match => {
        let mut out = Vec::with_capacity(items.len());
        out.push(head.clone());
        if let Some(target) = items.get(1) {
          out.push(expand_calcit_node_for_inspection(target, file_ns, locals, state)?);
        }
        for clause in items.iter().skip(2) {
          if let Calcit::List(clause_items) = clause
            && clause_items.len() >= 2
          {
            let mut clause_locals = locals.clone();
            collect_pattern_bindings(&clause_items[0], &mut clause_locals);
            let mut expanded_clause = Vec::with_capacity(clause_items.len());
            expanded_clause.push(clause_items[0].clone());
            for body_item in clause_items.iter().skip(1) {
              expanded_clause.push(expand_calcit_node_for_inspection(body_item, file_ns, &clause_locals, state)?);
            }
            out.push(Calcit::from(CalcitList::Vector(expanded_clause)));
          } else {
            out.push(expand_calcit_node_for_inspection(clause, file_ns, locals, state)?);
          }
        }
        return Ok(Calcit::from(CalcitList::Vector(out)));
      }
      _ => {
        let mut out = Vec::with_capacity(items.len());
        out.push(head.clone());
        for item in items.iter().skip(1) {
          out.push(expand_calcit_node_for_inspection(item, file_ns, locals, state)?);
        }
        return Ok(Calcit::from(CalcitList::Vector(out)));
      }
    }
  }

  if let Some(macro_info) = resolve_macro_head_for_inspection(head, file_ns, locals, state)? {
    if state.expansion_steps >= MAX_INSPECTION_EXPANSION_STEPS {
      return Err(format!(
        "Macro expansion exceeded maximum step limit ({MAX_INSPECTION_EXPANSION_STEPS}); possible recursive macro `{}/{}`",
        macro_info.def_ns, macro_info.name
      ));
    }
    state.expansion_steps += 1;
    state.macros_applied.push(format!("{}/{}", macro_info.def_ns, macro_info.name));
    let args_vec = items
      .view_from(1)
      .map_err(|err| format!("Failed to extract macro arguments: {err}"))?
      .to_vec();
    let args_list = CalcitList::from(args_vec.as_slice());
    let expanded_step = expand_single_macro_step(&macro_info, &args_list, file_ns, state)?;
    return expand_calcit_node_for_inspection(&expanded_step, file_ns, locals, state);
  }

  let mut out = Vec::with_capacity(items.len());
  for item in items.iter() {
    out.push(expand_calcit_node_for_inspection(item, file_ns, locals, state)?);
  }
  Ok(Calcit::from(CalcitList::Vector(out)))
}

/// Recursively expand macros in `node` within `file_ns` / `def_name` without
/// running full type checking or rejecting free local variables.
///
/// The caller must have populated `PROGRAM_CODE_DATA` (including `calcit.core`
/// and any project dependencies) and initialized builtin impls.
pub fn expand_cirru_macros_in_ns(
  node: &cirru_parser::Cirru,
  file_ns: &str,
  def_name: &str,
) -> Result<MacroExpansionInspection, String> {
  if matches!(node, cirru_parser::Cirru::Leaf(_)) {
    return Ok(MacroExpansionInspection {
      expanded: node.clone(),
      changed: false,
      expansion_steps: 0,
      macros_applied: vec![],
    });
  }

  let calcit_node = crate::data::cirru::code_to_calcit(node, file_ns, def_name, vec![])?;
  let mut state = InspectionState {
    expansion_steps: 0,
    macros_applied: vec![],
    check_warnings: RefCell::new(vec![]),
    call_stack: CallStackList::default(),
  };
  let locals = HashSet::new();
  let expanded_calcit =
    runner::with_stack_guard_suspended(|| expand_calcit_node_for_inspection(&calcit_node, file_ns, &locals, &mut state))?;

  if state.expansion_steps == 0 {
    return Ok(MacroExpansionInspection {
      expanded: node.clone(),
      changed: false,
      expansion_steps: 0,
      macros_applied: vec![],
    });
  }

  let expanded_cirru = crate::data::cirru::calcit_to_cirru(&expanded_calcit)?;
  Ok(MacroExpansionInspection {
    expanded: expanded_cirru,
    changed: true,
    expansion_steps: state.expansion_steps,
    macros_applied: state.macros_applied,
  })
}
