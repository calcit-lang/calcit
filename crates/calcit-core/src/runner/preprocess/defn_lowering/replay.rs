//! Source replay, trace checkpointing, parameter recheck preparation, and `:cases` verification.

use super::super::*;
use super::params::bind_fn_parameters_in_scope;
use super::return_checks::check_fn_body_return;

/// Keep expanded code for a type retry without freezing generated signatures.
pub(in super::super) fn body_for_parameter_recheck(form: &Calcit) -> Calcit {
  if let Calcit::Local(local) = form {
    // Resolve lexical occurrences and bindings again against the new scope;
    // their old payload-free types are no longer valid evidence.
    return Calcit::Symbol {
      sym: local.sym.clone(),
      info: local.info.clone(),
      location: local.location.clone(),
    };
  }
  let Calcit::List(items) = form else { return form.clone() };
  if matches!(
    items.first(),
    Some(Calcit::Syntax(CalcitSyntax::Quote | CalcitSyntax::Quasiquote, _))
  ) {
    return form.clone();
  }
  if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::AssertType, _)))
    && items
      .get(1)
      .and_then(|target| resolve_type_value(target, &ScopeTypes::new()))
      .is_some_and(|annotation| type_inference::has_inferred_empty_slot(&annotation))
  {
    // Retain the original absence evidence only as an assertion obligation.
    // The assertion handler refreshes its input from the new lexical scope.
    return form.clone();
  }
  if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Match, _)))
    && let Some(branches) = type_inference::preprocessed_match_branches(items)
  {
    // Indexed matches contain a declaration and a slot table, not source
    // branch pairs. Recreate the equivalent pairs before binding payloads.
    let mut forms = items.iter().take(2).cloned().collect::<Vec<_>>();
    forms.extend(
      branches
        .into_iter()
        .map(|(pattern, body)| Calcit::from(vec![pattern.clone(), body.clone()])),
    );
    return Calcit::from(forms.iter().map(body_for_parameter_recheck).collect::<Vec<_>>());
  }
  let mut items = items.to_vec();
  if items.len() == 4
    && matches!(
      items.first(),
      Some(Calcit::Syntax(
        CalcitSyntax::ParseCirruEdnAs
          | CalcitSyntax::TryParseCirruEdnAs
          | CalcitSyntax::DecodeMapAs
          | CalcitSyntax::TryDecodeMapAs
          | CalcitSyntax::EncodeMapAs,
        _
      ))
    )
  {
    // Decoder handles are derived core metadata, not source arguments.
    // Rebuild the decoder from its retained type expression on the retry.
    items.pop_if(|last| crate::calcit::data_shape::DataShapeGraph::from_calcit_handle(last).is_some());
  }
  if (items.len() == 3 && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::AnyBox, _))))
    || (items.len() == 4 && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::AnyDowncast, _))))
  {
    // Canonical Any TypeId handles are derived core metadata; strip before recheck.
    items.pop_if(|last| calcit::CompiledAnyTypeId::from_calcit_handle(last).is_some());
  }
  if matches!(
    items.first(),
    Some(Calcit::Syntax(
      CalcitSyntax::Defn | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport,
      _
    ))
  ) {
    // Macro-generated functions append this signature after their source
    // forms. Remove that one trailing copy, not the user's original hints.
    items.pop_if(|last| {
      matches!(
        last,
        Calcit::List(hint) if matches!(hint.call_kind(), CalcitCallKind::GeneratedFnHint | CalcitCallKind::TypedFnHint(_, true))
      )
    });
  }
  Calcit::from(items.iter().map(body_for_parameter_recheck).collect::<Vec<_>>())
}

/// Retained dependency or generated-location warnings can also be emitted by
/// replay. Compare complete diagnostics, and only across these two traversals.
pub(in super::super) fn discard_duplicate_replay_warnings(warnings: &mut Vec<LocatedWarning>, checkpoint: usize, replayed_from: usize) {
  let replayed = warnings.split_off(replayed_from);
  for warning in replayed {
    if !warnings[checkpoint..replayed_from].contains(&warning) {
      warnings.push(warning);
    }
  }
}

pub(super) struct TraceCheckpoint {
  expressions: Option<usize>,
  usages: Option<usize>,
  rewrites: Option<post_lowering::Checkpoint>,
}

impl TraceCheckpoint {
  pub(super) fn capture() -> Self {
    Self {
      expressions: SOURCE_EXPRESSION_TRACE.with(|trace| trace.borrow().as_ref().map(|trace| trace.expressions.len())),
      usages: RESOLVED_SOURCE_USAGE_TRACE.with(|trace| trace.borrow().as_ref().map(Vec::len)),
      rewrites: post_lowering::Scope::checkpoint(),
    }
  }

  pub(super) fn rollback(&mut self) {
    if let Some(len) = self.expressions {
      SOURCE_EXPRESSION_TRACE.with(|trace| {
        if let Some(trace) = trace.borrow_mut().as_mut() {
          trace.expressions.truncate(len);
        }
      });
    }
    if let Some(len) = self.usages {
      RESOLVED_SOURCE_USAGE_TRACE.with(|trace| {
        if let Some(trace) = trace.borrow_mut().as_mut() {
          trace.truncate(len);
        }
      });
    }
    post_lowering::Scope::rollback(self.rewrites.take());
  }
}

struct CaseTraceRestore(TraceCheckpoint);

impl Drop for CaseTraceRestore {
  fn drop(&mut self) {
    self.0.rollback();
  }
}

/// Replay a function body after invalidating assignable capture refinements when
/// a `recur` re-enters earlier forms after mutating captured locals.
#[allow(clippy::too_many_arguments)]
pub(super) fn replay_body_without_assignable_refinements<F>(
  args: &CalcitList,
  info: &CalcitSymbolInfo,
  body_defs: &HashSet<Arc<str>>,
  body_types: &mut ScopeTypes,
  xs: &mut FingerVec<Calcit>,
  processed_body: &mut Vec<Calcit>,
  mut initial_scope: ScopeTypes,
  initial_forms: FingerVec<Calcit>,
  initial_processed_body: Vec<Calcit>,
  initial_warnings: usize,
  initial_advisories: usize,
  initial_trace: &mut TraceCheckpoint,
  initial_proof_errors: Option<usize>,
  tail_index: Option<usize>,
  tail_result: Option<&tail_context::Expected>,
  retain_fn_hint: &F,
  ctx: &PreprocessContext,
) -> Result<(), CalcitErr>
where
  F: Fn(&Calcit, Calcit) -> Calcit,
{
  // A tail transfer re-enters earlier forms after effects from the
  // previous iteration. Recheck source without entry-only facts, reusing
  // retained macro expansions so evaluation and source identities survive.
  // Dependencies compiled on demand remain cached. Keep their diagnostics,
  // but discard this body's warnings and evidence along with its first pass.
  let mut warning_index = 0;
  ctx.check_warnings.borrow_mut().retain(|warning| {
    let location = warning.location();
    let retain = warning_index < initial_warnings || location.ns != info.at_ns || location.def != info.at_def;
    warning_index += 1;
    retain
  });
  rollback_body_advisories(initial_advisories, info.at_ns.as_ref(), info.at_def.as_ref());
  initial_trace.rollback();
  if let Some(len) = initial_proof_errors {
    PROOF_ERROR_COLLECTOR.with(|collector| {
      if let Some(collector) = collector.borrow_mut().as_mut() {
        collector.errors.truncate(len);
      }
    });
  }
  invalidate_assignable_refinements(&mut initial_scope);
  *body_types = initial_scope;
  *xs = initial_forms;
  *processed_body = initial_processed_body;
  source_replay::Scope::rewind_function();
  let replayed_from = ctx.check_warnings.borrow().len();
  let replay_result = (|| -> Result<(), CalcitErr> {
    for (index, source) in args.iter().enumerate().skip(2) {
      let _tail = tail_context::TailScope::offer(if Some(index) == tail_index { tail_result.cloned() } else { None });
      let form = retain_fn_hint(
        source,
        preprocess_expr(source, body_defs, body_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack)?,
      );
      condition_evidence::establish_normal_exit(&form, body_types);
      processed_body.push(form.clone());
      *xs = xs.push_right(form);
    }
    Ok(())
  })();
  discard_duplicate_replay_warnings(&mut ctx.check_warnings.borrow_mut(), initial_warnings, replayed_from);
  replay_result
}

/// Verify a `defn` body against every declared `:cases` specialization (#2736).
///
/// Each case re-preprocesses the body with that case's parameter types, rest type,
/// and lexical generics under static type-predicate branch pruning, then checks the
/// body's return expression against that case's declared return type. Traces and
/// post-lowering rewrites from speculative case passes are rolled back so the base
/// lowered definition remains the sole emitted runtime code.
#[allow(clippy::too_many_arguments)]
pub(in super::super) fn verify_defn_cases(
  base_signature: &CalcitFnTypeAnnotation,
  base_async_invocation: bool,
  base_tail_result: Option<&tail_context::Expected>,
  def_name: &str,
  info: &Arc<CalcitSymbolInfo>,
  args: &CalcitList,
  zs: &[Calcit],
  param_symbols: &[Arc<str>],
  body_defs: &HashSet<Arc<str>>,
  has_marked_args: bool,
  tail_index: Option<usize>,
  definition_location: &NodeLocation,
  ctx: &mut PreprocessContext,
) -> Result<(), CalcitErr> {
  let _case_mode = CaseBodyVerificationScope::enter();

  for (case_idx, raw_case) in base_signature.cases.iter().enumerate() {
    let _restore = CaseTraceRestore(TraceCheckpoint::capture());
    let case_label = format!(" (while verifying `:cases` #{} `{}`)", case_idx + 1, raw_case.describe());
    let mut case_fn = if raw_case.generics.is_empty() {
      raw_case.as_ref().clone()
    } else {
      raw_case.with_lexical_binders()
    };
    if base_async_invocation && !case_fn.is_async_invocation() {
      case_fn = case_fn.with_async_invocation();
    }
    let case_fn = Arc::new(case_fn);

    let mut case_body_types = ctx.scope_types.clone();
    case_body_types.clear_generics();
    for sym in param_symbols {
      case_body_types.shadow_parameter(sym);
    }
    case_body_types.bind_function_generics(&case_fn, ctx.file_ns);

    let mut case_zs = zs.to_vec();
    let case_recur_param_types =
      bind_fn_parameters_in_scope(Some(&case_fn), param_symbols, &mut case_zs, &mut case_body_types, ctx.file_ns);
    case_body_types.set_recur_parameters((!has_marked_args).then_some(case_recur_param_types.as_slice()));
    if info.at_ns.as_ref() == ctx.file_ns && info.at_def.as_ref() == def_name {
      case_body_types.mark_defn_parameters(param_symbols);
    }

    let mut case_proof_bindings = proof_provenance::BindingScope::new();
    for parameter in &case_zs {
      case_proof_bindings.bind(parameter, None, &case_body_types);
    }
    let mut case_explicit_open = explicit_open::ExplicitOpenScope::new();
    for parameter in &case_zs {
      let open = matches!(parameter, Calcit::Local(local) if contains_dynamic_type(local.type_info.as_ref()));
      case_explicit_open.bind(parameter, open);
    }

    let case_return_type = {
      let local = resolve_local_type_refs_for_body(case_fn.return_type.clone(), &case_body_types);
      resolve_namespace_type_refs_for_body(local, ctx.file_ns)
    };

    let case_warnings = RefCell::new(Vec::new());
    let mut case_processed_body: Vec<Calcit> = Vec::new();
    source_replay::Scope::rewind_function();

    let case_result = (|| -> Result<(), CalcitErr> {
      for (index, source) in args.iter().enumerate().skip(2) {
        if is_source_hint_form(source) {
          continue;
        }
        // Offer the same tail context that the executable base pass used, never a
        // case-only return target that would silently coerce tags/literals differently
        // from the emitted runtime body.
        let _tail = tail_context::TailScope::offer(if Some(index) == tail_index {
          base_tail_result.cloned()
        } else {
          None
        });
        let form = preprocess_expr(source, body_defs, &mut case_body_types, ctx.file_ns, &case_warnings, ctx.call_stack)?;
        condition_evidence::establish_normal_exit(&form, &mut case_body_types);
        case_processed_body.push(form);
      }

      check_fn_body_return(
        &case_processed_body,
        &case_return_type,
        &case_return_type,
        matches!(
          CalcitTypeAnnotation::expand_value_type_aliases(&case_return_type).as_ref(),
          CalcitTypeAnnotation::Dynamic
        ),
        case_fn.is_async_invocation(),
        &case_body_types,
        (!has_marked_args).then_some(case_recur_param_types.as_slice()),
        ctx.file_ns,
        def_name,
        definition_location,
        ctx.call_location.as_ref(),
        ctx.call_stack,
        &case_warnings,
      )
    })();

    let mut parent_warnings = ctx.check_warnings.borrow_mut();
    for mut warning in case_warnings.into_inner() {
      let already_reported = parent_warnings.iter().any(|existing| {
        existing.code() == warning.code() && existing.location() == warning.location() && existing.message() == warning.message()
      });
      if !already_reported {
        warning.append_message(&case_label);
        parent_warnings.push(warning);
      }
    }
    drop(parent_warnings);

    if let Err(mut error) = case_result {
      error.msg.push_str(&case_label);
      return Err(error);
    }
  }

  Ok(())
}
