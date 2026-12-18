//! Function return-type inference, contextual return checks, strict Unit/nil checks,
//! and bare zero-argument enum constructor checks.

use super::super::*;
use super::nil_branch::check_function_return_nil_branch;

pub(in super::super) fn reject_strict_nil_for_unit_return(
  fn_body: &[Calcit],
  declared_return_type: &Arc<CalcitTypeAnnotation>,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  if !strict_types_enabled()
    || !should_emit_project_source_lint(file_ns)
    || !matches!(declared_return_type.as_ref(), CalcitTypeAnnotation::Unit)
  {
    return Ok(());
  }

  // Match the executable body used by runtime construction: surrounding
  // schema hints are removed, and an otherwise empty body returns Nil.
  let returned_expr = fn_body
    .iter()
    .rev()
    .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
    .unwrap_or(&Calcit::Nil);
  let Some(actual_type) = resolve_type_value(returned_expr, scope_types) else {
    return Ok(());
  };
  if !matches!(actual_type.as_ref(), CalcitTypeAnnotation::Nil) {
    return Ok(());
  }

  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "function `{file_ns}/{def_name}` declares Unit but returns nil; replace the returned nil or legacy `;nil` with `&unit`, or end the body with an effect that already returns Unit"
    ),
    "E_NIL_LITERAL_FORBIDDEN",
    call_stack,
    find_preferred_macro_location(call_stack)
      .or(call_location)
      .or_else(|| returned_expr.get_location()),
  ))
}

/// Return constructor name and produced enum type for a bare zero-argument
/// `%name` function value. A list call is intentionally excluded.
pub(in super::super) fn bare_zero_argument_enum_producer(
  value: &Calcit,
  scope_types: &ScopeTypes,
) -> Option<(Arc<str>, Arc<CalcitTypeAnnotation>)> {
  let name = match value {
    Calcit::Fn { info, .. } => info.name.clone(),
    Calcit::Import(CalcitImport { def, .. }) => def.clone(),
    Calcit::Symbol { sym, .. } => sym.clone(),
    Calcit::Local(local) => local.sym.clone(),
    _ => return None,
  };
  // `%name` is the source convention for enum-variant constructor functions.
  // Ordinary zero-argument functions that happen to return an enum stay
  // first-class values and continue through the normal Fn type checks.
  if !name.starts_with('%') {
    return None;
  }
  let signature = resolve_type_value(value, scope_types)?.resolve_to_fn()?;
  if !signature.arg_types.is_empty() || signature.rest_type.is_some() || signature.return_type.resolve_to_enum().is_none() {
    return None;
  }
  Some((name, signature.return_type.clone()))
}

/// Reject a bare enum constructor where the surrounding strict context
/// requires an enum value, descending through value-producing control flow.
pub(in super::super) fn reject_strict_bare_enum_constructor_value(
  value: &Calcit,
  expected_type: &Arc<CalcitTypeAnnotation>,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
  fallback_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  if !strict_types_enabled() || !should_emit_project_source_lint(file_ns) || expected_type.resolve_to_enum().is_none() {
    return Ok(());
  }

  if let Calcit::List(items) = value {
    match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::If, _)) => {
        for branch in items.iter().skip(2).take(2) {
          reject_strict_bare_enum_constructor_value(
            branch,
            expected_type,
            scope_types,
            file_ns,
            def_name,
            call_stack,
            fallback_location.clone(),
          )?;
        }
        return Ok(());
      }
      Some(Calcit::Syntax(CalcitSyntax::Match, _)) => {
        let branches: Vec<&Calcit> = match (items.get(2), items.get(3)) {
          (Some(Calcit::EnumDef(_)), Some(Calcit::List(table))) => {
            table.iter().filter(|branch| !matches!(branch, Calcit::Nil)).collect()
          }
          _ => items.iter().skip(2).collect(),
        };
        for branch in branches {
          if let Calcit::List(pair) = branch
            && let Some(branch_value) = pair.get(1)
          {
            reject_strict_bare_enum_constructor_value(
              branch_value,
              expected_type,
              scope_types,
              file_ns,
              def_name,
              call_stack,
              fallback_location.clone(),
            )?;
          }
        }
        return Ok(());
      }
      Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
        if let Some(returned) = items.get(items.len().saturating_sub(1)) {
          return reject_strict_bare_enum_constructor_value(
            returned,
            expected_type,
            scope_types,
            file_ns,
            def_name,
            call_stack,
            fallback_location,
          );
        }
      }
      _ => {}
    }
  }

  let Some((constructor, produced_type)) = bare_zero_argument_enum_producer(value, scope_types) else {
    return Ok(());
  };
  let mut bindings = HashMap::new();
  if !produced_type
    .as_ref()
    .compatible_with_bindings(expected_type.as_ref(), &mut bindings)
  {
    return Ok(());
  }

  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "bare zero-argument enum constructor `{}` is used as a value in `{file_ns}/{def_name}`; expected `{}`, but the bare symbol is a function returning `{}`; invoke it as `({})`",
      constructor,
      expected_type.to_brief_string(),
      produced_type.to_brief_string(),
      constructor,
    ),
    "E_ENUM_CONTRACT",
    call_stack,
    value.get_location().or(fallback_location),
  ))
}

/// Reject equality that compares enum constructor functions and can therefore
/// make the same missing invocation appear to pass.
pub(in super::super) fn reject_strict_bare_enum_constructor_comparison(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !strict_types_enabled()
    || !should_emit_project_source_lint(file_ns)
    || !matches!(canonical_absence_operation_name(head), Some("=" | "&="))
  {
    return Ok(());
  }

  let producers = args
    .iter()
    .filter_map(|value| {
      bare_zero_argument_enum_producer(value, scope_types).map(|(constructor, produced)| (value, constructor, produced))
    })
    .collect::<Vec<_>>();
  if producers.len() < 2 {
    return Ok(());
  }
  if !producers.iter().all(|(_, _, produced)| {
    let mut bindings = HashMap::new();
    produced.as_ref().compatible_with_bindings(producers[0].2.as_ref(), &mut bindings)
  }) {
    return Ok(());
  }

  let (value, constructor, produced_type) = &producers[0];
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "comparison in `{file_ns}/{def_name}` uses bare zero-argument enum constructor `{}` as a value; both operands can compare as functions and mask the missing invocation; compare constructed `{}` values by writing `({})`",
      constructor,
      produced_type.to_brief_string(),
      constructor,
    ),
    "E_ENUM_CONTRACT",
    call_stack,
    value.get_location().or_else(|| head.get_location()),
  ))
}

/// Run the standard return-value checks for a preprocessed function body.
#[allow(clippy::too_many_arguments)]
pub(super) fn check_fn_body_return(
  processed_body: &[Calcit],
  return_type_hint: &Arc<CalcitTypeAnnotation>,
  checked_return_type: &Arc<CalcitTypeAnnotation>,
  explicit_dynamic_return: bool,
  is_async_invocation: bool,
  body_types: &ScopeTypes,
  recur_param_types: Option<&[Arc<CalcitTypeAnnotation>]>,
  file_ns: &str,
  def_name: &str,
  definition_location: &NodeLocation,
  call_location: Option<&NodeLocation>,
  call_stack: &CallStackList,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) -> Result<(), CalcitErr> {
  let fallback_call_location = || call_location.cloned().or_else(|| Some(definition_location.clone()));
  if let Some(returned_expr) = processed_body.last() {
    reject_strict_bare_enum_constructor_value(
      returned_expr,
      return_type_hint,
      body_types,
      file_ns,
      def_name,
      call_stack,
      fallback_call_location(),
    )?;
  }
  check_function_return_nil_branch(
    processed_body,
    return_type_hint.as_ref(),
    explicit_dynamic_return,
    body_types,
    file_ns,
    call_stack,
    Some(definition_location),
  )?;
  reject_strict_nil_for_unit_return(
    processed_body,
    return_type_hint,
    body_types,
    file_ns,
    def_name,
    call_stack,
    fallback_call_location(),
  )?;
  check_function_return_type(
    processed_body,
    checked_return_type,
    is_async_invocation,
    body_types,
    recur_param_types,
    CallTypeCheckInfo {
      file_ns,
      def_name,
      // A macro may place a caller-written expression in the generated
      // return position; its proof debt belongs to that caller source,
      // not to the template that produced the function head.
      call_location: processed_body
        .iter()
        .rev()
        .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
        .and_then(Calcit::get_location)
        .and_then(|returned| find_macro_location_in_def(call_stack, &returned.ns, &returned.def))
        .or_else(|| find_preferred_macro_location(call_stack).filter(|location| location.def.as_ref() != GENERATED_DEF))
        .or_else(|| call_location.cloned())
        .or_else(|| {
          call_stack
            .0
            .first()
            .map(|frame| NodeLocation::new(frame.ns.to_owned(), frame.def.to_owned(), Arc::new(vec![])))
        })
        .or_else(|| Some(definition_location.clone())),
    },
    check_warnings,
  )
  .map_err(|mut error| {
    error.stack = call_stack.clone();
    error
  })
}

/// Detect or infer the function's return type from its preprocessed body and
/// record any pending redundant-hint advisory when inferred and written returns match.
#[allow(clippy::too_many_arguments)]
pub(super) fn detect_body_return_type(
  processed_body: &[Calcit],
  lexical_generics: &[Arc<str>],
  strict_generated_by_macro: bool,
  infer_contextual_callback: bool,
  has_marked_args: bool,
  expected_fn_schema: Option<&Arc<CalcitFnTypeAnnotation>>,
  body_types: &ScopeTypes,
  recur_param_types: &[Arc<CalcitTypeAnnotation>],
  redundant_hint_pending: Option<(Arc<CalcitTypeAnnotation>, NodeLocation)>,
  file_ns: &str,
) -> Arc<CalcitTypeAnnotation> {
  // Extract return type hint from processed body (after preprocessing)
  let mut detected_return_type = detect_return_type_hint_from_processed_body(processed_body);
  if let Some(CalcitTypeAnnotation::Fn(signature)) = processed_body
    .iter()
    .find_map(|form| CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form_in_scope(form, lexical_generics))
    .as_deref()
  {
    detected_return_type = signature.return_type.clone();
  }
  if (strict_generated_by_macro || infer_contextual_callback)
    && matches!(detected_return_type.as_ref(), CalcitTypeAnnotation::Dynamic)
    && let Some(body) = processed_body
      .iter()
      .rev()
      .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
    && let Some(inferred) = if type_inference::expression_definitely_diverges(body) {
      Some(crate::calcit::type_annotation::NEVER_TYPE.clone())
    } else if !has_marked_args {
      type_inference::infer_function_exit_type(body, body_types, recur_param_types)
    } else {
      resolve_type_value(body, body_types)
    }
    && !matches!(inferred.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn)
  {
    detected_return_type = inferred;
  }
  if infer_contextual_callback
    && matches!(
      detected_return_type.as_ref(),
      CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Dynamic
    )
    && let Some(expected_return) = expected_fn_schema.map(|schema| &schema.return_type)
    && matches!(
      CalcitTypeAnnotation::expand_schema_alias(expected_return).as_ref(),
      CalcitTypeAnnotation::Tuple(_)
    )
    && let Some(body) = processed_body
      .iter()
      .rev()
      .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
    && let Some(tuple_return) = type_checking::body_tail_tuple_evidence(body, expected_return, body_types)
  {
    detected_return_type = tuple_return;
  }
  // Without the hint the context's open result would be inferred from the
  // body; the hint only repeats it when that inference already agrees.
  if let Some((written_return, location)) = redundant_hint_pending
    && !has_marked_args
    && let Some(body) = processed_body
      .iter()
      .rev()
      .find(|form| !crate::builtins::syntax::is_function_metadata_hint(form))
    && !type_inference::expression_definitely_diverges(body)
    && let Some(inferred) = type_inference::infer_function_exit_type(body, body_types, recur_param_types)
    && redundant_hint::same_result(&written_return, &inferred, file_ns)
  {
    redundant_hint::record(&location);
  }
  detected_return_type
}

/// Open only callee-owned output type variables in a contextual callback's expected return type.
pub(super) fn compute_open_contextual_output(
  infer_contextual_callback: bool,
  expected_fn_schema: Option<&Arc<CalcitFnTypeAnnotation>>,
  expected_callee_owned_generics: &[Arc<str>],
) -> Option<Arc<CalcitTypeAnnotation>> {
  if !infer_contextual_callback {
    return None;
  }
  expected_fn_schema.and_then(|expected| {
    let mut input_types = expected.arg_types.clone();
    input_types.extend(expected.rest_type.iter().cloned());
    let input_variables = crate::calcit::type_annotation::free_type_variable_names(&input_types);
    let return_variables = crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&expected.return_type));
    let open_binders = return_variables
      .into_iter()
      .filter(|name| expected_callee_owned_generics.contains(name) && !input_variables.contains(name))
      .map(|name| (name, calcit::DYNAMIC_TYPE.clone()))
      .collect::<HashMap<_, _>>();
    (!open_binders.is_empty()).then(|| expected.return_type.substitute_free_type_vars(&open_binders))
  })
}

/// Resolve the return type hint and the target return type checked against the body.
#[allow(clippy::too_many_arguments)]
pub(super) fn resolve_return_check_targets(
  generated_fn_schema: Option<&Arc<CalcitFnTypeAnnotation>>,
  effective_fn_schema: Option<&Arc<CalcitFnTypeAnnotation>>,
  expected_fn_schema: Option<&Arc<CalcitFnTypeAnnotation>>,
  detected_return_type: &Arc<CalcitTypeAnnotation>,
  open_contextual_output: Option<Arc<CalcitTypeAnnotation>>,
  check_contextual_return: bool,
  has_body_fn_hint: bool,
  contextual_return_constraint: Option<Arc<CalcitTypeAnnotation>>,
  expected_callee_owned_generics: &[Arc<str>],
  body_types: &ScopeTypes,
) -> (Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>) {
  let return_type_hint = if let Some(fn_annot) = generated_fn_schema {
    fn_annot.return_type.clone()
  } else if matches!(detected_return_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
    effective_fn_schema
      .map(|schema| schema.return_type.clone())
      .unwrap_or_else(|| detected_return_type.clone())
  } else {
    detected_return_type.clone()
  };
  // Keep independently inferred callable metadata, but diagnose a definite
  // contextual shape contradiction at the callback's actual return. Empty
  // seed slots are provisional inference, not declared output restrictions.
  let checked_return_type = if let Some(open_return) = open_contextual_output {
    // Keep the callback contract's known structure and captured variables,
    // opening only output binders owned by the callee.
    open_return
  } else if check_contextual_return && !has_body_fn_hint {
    contextual_return_constraint
      .filter(|expected| {
        !type_inference::has_inferred_empty_slot(expected) && !matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic)
      })
      .unwrap_or_else(|| return_type_hint.clone())
  } else {
    contextual_return_constraint
      .filter(|expected| {
        if type_inference::has_inferred_empty_slot(expected)
          || matches!(
            detected_return_type.as_ref(),
            CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::Syntax(_)
          )
        {
          return false;
        }
        if matches!(expected.as_ref(), CalcitTypeAnnotation::TypeVar(_))
          && matches!(detected_return_type.as_ref(), CalcitTypeAnnotation::TypeVar(_))
        {
          let actual = detected_return_type.clone();
          let returned_input_binder = expected_fn_schema.is_some_and(|signature| {
            signature.arg_types.iter().chain(signature.rest_type.iter()).any(|input| {
              body_types
                .call_type_proof(&[], std::slice::from_ref(input), std::slice::from_ref(&actual))
                .prove(&actual, input)
                .is_proven()
            })
          });
          // A returned input can infer a callee-owned output slot, but
          // cannot replace an already established caller result binder.
          // Both captured and parameter binders retain their identities.
          if returned_input_binder
            && matches!(expected.as_ref(), CalcitTypeAnnotation::TypeVar(name)
              if expected_callee_owned_generics.contains(name))
          {
            return false;
          }
          return !body_types
            .call_type_proof(&[], std::slice::from_ref(expected), std::slice::from_ref(&actual))
            .prove(&actual, expected)
            .is_proven();
        }
        !return_type_hint.is_compatible_with(expected)
      })
      .unwrap_or_else(|| return_type_hint.clone())
  };
  (return_type_hint, checked_return_type)
}
