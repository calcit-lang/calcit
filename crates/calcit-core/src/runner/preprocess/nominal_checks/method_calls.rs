use super::super::*;

/// Prefer retained source over generated macro operands in call diagnostics.
pub(in super::super) fn preferred_source_call_location(
  location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Option<NodeLocation> {
  location
    .filter(|location| location.def.as_ref() != GENERATED_DEF)
    .or_else(|| find_preferred_macro_location(call_stack).filter(|location| location.def.as_ref() != GENERATED_DEF))
    .or_else(|| {
      call_stack.as_list().iter().find_map(|frame| {
        let source = |location: &NodeLocation| location.def.as_ref() != GENERATED_DEF && location.ns.as_ref() != calcit::CORE_NS;
        find_calcit_location_matching(&frame.code, source).or_else(|| {
          frame
            .args
            .iter()
            .find_map(|argument| find_calcit_location_matching(argument, source))
        })
      })
    })
}

/// Prove a method callback argument when compatibility leaves generic
/// callbacks uninstantiated or leaves empty-receiver generics (`Never`) unbound.
pub(in super::super) fn method_callback_proof_matches(
  signature_generics: &[Arc<str>],
  expected_receiver: Option<&Arc<CalcitTypeAnnotation>>,
  receiver_type: &CalcitTypeAnnotation,
  expected_arg: &CalcitTypeAnnotation,
  actual_arg: &CalcitTypeAnnotation,
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  scope_types: &ScopeTypes,
) -> bool {
  let generic_callback = matches!(actual_arg, CalcitTypeAnnotation::Fn(actual) if !actual.generics.is_empty());
  let universal_expected_callback = expected_arg
    .resolve_to_nonoptional_fn()
    .is_some_and(|expected| !expected.generics.is_empty());
  let empty_receiver_callback = receiver_type.contains_never() && expected_arg.resolve_to_nonoptional_fn().is_some();
  if (!generic_callback && !universal_expected_callback && !empty_receiver_callback)
    || expected_arg.resolve_to_nonoptional_fn().is_none()
  {
    return false;
  }
  let expected = expected_arg.substitute_free_type_vars(bindings);
  let mut expected_inputs = Vec::with_capacity(2);
  let mut actual_inputs = Vec::with_capacity(2);
  if let Some(exp_recv) = expected_receiver {
    expected_inputs.push(exp_recv.clone());
    actual_inputs.push(Arc::new(receiver_type.clone()));
  }
  expected_inputs.push(expected.clone());
  actual_inputs.push(Arc::new(actual_arg.clone()));
  let mut proof = scope_types.call_type_proof(signature_generics, &expected_inputs, &actual_inputs);
  if let Some(exp_recv) = expected_receiver
    && proof.prove(receiver_type, exp_recv.as_ref()).is_mismatch()
  {
    return false;
  }
  let result = proof.prove(actual_arg, &expected);
  let matched = if generic_callback || universal_expected_callback {
    result.is_proven()
  } else {
    !result.is_mismatch()
  };
  if matched {
    for generic in signature_generics {
      if !bindings.contains_key(generic)
        && let Some(resolved) = proof.result(&CalcitTypeAnnotation::TypeVar(generic.clone()))
      {
        bindings.insert(generic.clone(), resolved);
      }
    }
  }
  matched
}

#[allow(clippy::too_many_arguments)]
pub(in super::super) fn method_arg_matches_with_bindings(
  signature_generics: &[Arc<str>],
  expected_receiver: Option<&Arc<CalcitTypeAnnotation>>,
  receiver_type: &CalcitTypeAnnotation,
  expected_type: &CalcitTypeAnnotation,
  actual_type: &CalcitTypeAnnotation,
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  scope_types: &ScopeTypes,
) -> bool {
  let universal_expected_callback = expected_type
    .resolve_to_nonoptional_fn()
    .is_some_and(|expected| !expected.generics.is_empty());
  if universal_expected_callback {
    method_callback_proof_matches(
      signature_generics,
      expected_receiver,
      receiver_type,
      expected_type,
      actual_type,
      bindings,
      scope_types,
    )
  } else {
    actual_type.compatible_with_bindings(expected_type, bindings)
      || method_callback_proof_matches(
        signature_generics,
        expected_receiver,
        receiver_type,
        expected_type,
        actual_type,
        bindings,
        scope_types,
      )
  }
}

/// Validate method argument count and types against the receiver contract.
pub(in super::super) fn check_struct_method_args(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  source_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  // Only check Method(Invoke) calls
  let Calcit::Method(method_name, calcit::MethodKind::Invoke(_) | calcit::MethodKind::ExternalInvoke(_)) = head else {
    return;
  };
  // Method heads carry no coordinate. Prefer the caller's retained source,
  // then fall back to the first source operand.
  let call_location = source_location.or_else(|| head.get_location()).or_else(|| {
    args
      .iter()
      .find_map(|arg| find_calcit_location_matching(arg, |location| location.def.as_ref() != GENERATED_DEF))
  });

  // Need receiver to get method info
  let Some(receiver) = args.first() else {
    return;
  };

  // Get receiver type
  let Some(type_value) = resolve_type_value(receiver, scope_types) else {
    return; // No type info, skip check
  };

  if let Some(traits) = trait_list_for_receiver(type_value.as_ref(), scope_types)
    && let Some(candidate) = selected_trait_method(&traits, method_name.as_ref())
  {
    let method_type = candidate.method_type;
    let Some(signature) = method_type.as_function() else {
      return;
    };

    type_checking::check_method_call_arg_types(
      head,
      signature,
      args,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location,
      },
      check_warnings,
    );
    return;
  }

  // Get impl structs for the type
  let Some(impl_values) = get_impls_from_type(&type_value) else {
    return; // No impl struct, skip check
  };

  // Get method entry from impl records
  let method_str = method_name.as_ref();
  let Some(method_entry) = find_method_entry_for_type(type_value.as_ref(), &impl_values, method_str) else {
    return; // Method not found (will be caught by validate_method_call)
  };
  check_struct_update_fields(method_entry, args, scope_types, file_ns, def_name, check_warnings);

  // Get function info from method entry
  let declared_schema = match method_entry {
    Calcit::Import(import) => Some((
      import.ns.as_ref(),
      program::lookup_def_schema(&import.ns, &import.def),
      format!("{} / {}", import.ns, import.def),
    )),
    Calcit::Fn { info, .. } if info.def_ref.is_some() => Some((
      info.def_ns.as_ref(),
      program::lookup_def_schema(&info.def_ns, &info.name),
      format!("{} / {}", info.def_ns, info.name),
    )),
    _ => None,
  };
  if let Some((schema_ns, schema, implementation_name)) = declared_schema
    && schema.contains_type_var()
    && type_value.as_ref().resolve_to_enum().is_some()
  {
    let Some(signature) = schema.as_function() else {
      return;
    };
    let Ok(method_args) = args.skip(1) else {
      return;
    };
    let expected_count = signature.arg_types.len();
    let actual_with_receiver = method_args.len() + 1;
    let trailing_options = if signature.rest_type.is_none() {
      calcit::trailing_option_arg_count(&signature.arg_types, expected_count)
    } else {
      0
    };
    let accepts_omission = trailing_options > 0 && (expected_count - trailing_options..=expected_count).contains(&actual_with_receiver);
    if expected_count != 0 && expected_count != actual_with_receiver && !accepts_omission {
      gen_check_warning_code(
        format!(
          "[Error] Method `.{method_name}` expects {expected_count} args (including receiver), got {actual_with_receiver} in call at {file_ns}/{def_name}"
        ),
        "E_ARITY",
        file_ns,
        check_warnings,
      );
      return;
    }

    let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    if let Some(expected_receiver) = signature.arg_types.first() {
      type_value
        .as_ref()
        .compatible_with_bindings(expected_receiver.as_ref(), &mut bindings);
    }
    for (idx, (arg, expected_type)) in method_args.iter().zip(signature.arg_types.iter().skip(1)).enumerate() {
      if matches!(**expected_type, CalcitTypeAnnotation::Dynamic) {
        continue;
      }
      if let Some(actual_type) = resolve_type_value(arg, scope_types)
        && !method_arg_matches_with_bindings(
          &signature.generics,
          signature.arg_types.first(),
          type_value.as_ref(),
          expected_type.as_ref(),
          actual_type.as_ref(),
          &mut bindings,
          scope_types,
        )
      {
        let resolved_expected = expected_type.substitute_free_type_vars(&bindings);
        let expected_str = resolved_expected.to_brief_string();
        let actual_str = actual_type.as_ref().to_brief_string();
        let mut message = format!(
          "[Error] Method `.{method_name}` arg {} expects type `{expected_str}`, but got `{actual_str}` in call at {file_ns}/{def_name} (implementation {implementation_name})",
          idx + 2,
        );
        let effect_mismatch = type_checking::callback_effect_mismatch_for_target(
          resolved_expected.as_ref(),
          actual_type.as_ref(),
          &format!("arg {} of `.{method_name}`", idx + 2),
          true,
        );
        if let Some(mismatch) = &effect_mismatch {
          type_checking::append_callback_effect_mismatch_message(&mut message, mismatch);
        }
        gen_check_warning_code_at_with_types_and_hint(
          message,
          "E_FN_ARG_TYPE_MISMATCH",
          file_ns,
          call_location.clone(),
          expected_str,
          actual_str,
          effect_mismatch.map(|mismatch| mismatch.hint),
          check_warnings,
        );
      }
    }
    type_checking::check_enum_method_where_bounds(
      head,
      (schema_ns, &schema, signature),
      args,
      &bindings,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location,
      },
      check_warnings,
    );
    return;
  }

  let fn_info: Option<&CalcitFn> = match method_entry {
    Calcit::Fn { info, .. } => Some(info.as_ref()),
    Calcit::Proc(proc) => {
      // Inlined methods return before the lowered Proc call is preprocessed.
      check_proc_arg_types(proc, args, scope_types, file_ns, def_name, call_location, check_warnings);
      return;
    }
    _ => None,
  };

  let Some(fn_info) = fn_info else {
    if let Some(inferred_fn) = infer_type_from_expr(method_entry, scope_types).and_then(|t| t.resolve_to_nonoptional_fn()) {
      let mut adjusted = inferred_fn.as_ref().clone();
      if let Some(bindings) = method_receiver_bindings(type_value.as_ref(), &inferred_fn, Some(scope_types)) {
        // Preserve the receiver parameter so the checker still proves its bounds.
        for argument in adjusted.arg_types.iter_mut().skip(1) {
          *argument = argument.substitute_free_type_vars(&bindings);
        }
        adjusted.rest_type = adjusted.rest_type.map(|rest| rest.substitute_free_type_vars(&bindings));
      } else if let Some(receiver) = adjusted.arg_types.first_mut() {
        // Explicit impl attachment can leave nominal receiver guards to runtime.
        // Without a proof, do not specialize the rest of the signature.
        *receiver = calcit::DYNAMIC_TYPE.clone();
      }
      type_checking::check_method_call_arg_types(
        head,
        &Arc::new(adjusted),
        args,
        scope_types,
        &CallTypeCheckInfo {
          file_ns,
          def_name,
          call_location,
        },
        check_warnings,
      );
    }
    return;
  };
  let declared_method_schema = program::lookup_def_schema(&fn_info.def_ns, &fn_info.name);
  let declared_method = Some((fn_info.def_ns.as_ref(), &declared_method_schema));
  // Core methods report against the same receiver-bound contract that
  // `method_call_signature` proves, so the lowered direct call agrees.
  if let Some(signature) = type_inference::checked_method_signature(fn_info, args, scope_types) {
    type_checking::check_method_call_arg_types_with_declared(
      head,
      &signature,
      declared_method,
      args,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location,
      },
      check_warnings,
    );
    return;
  }

  if let Some(schema_fn) = declared_method_schema.resolve_to_fn()
    && let Some(selected_case) = checked_call_contract::select_fn_case(schema_fn.as_ref(), &fn_info.def_ns, args, scope_types)
  {
    type_checking::check_method_call_arg_types_with_declared(
      head,
      &selected_case,
      declared_method,
      args,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location,
      },
      check_warnings,
    );
    return;
  }

  // Method args exclude receiver (first argument in args list)
  let Ok(method_args) = args.skip(1) else {
    return;
  };

  // Check argument count
  // For method calls like `data .map f`, the receiver is already the first arg
  // So we need: actual_count + 1 (receiver) = expected_count
  let expected_count = fn_info.args.as_ref().param_len();
  let actual_count = method_args.len();
  let actual_with_receiver = actual_count + 1; // Include receiver in count

  // Check for variadic args (has RestMark)
  let has_variadic = fn_info.call_shape.has_rest()
    || matches!(fn_info.args.as_ref(), CalcitFnArgs::MarkedArgs(xs) if xs.iter().any(|label| matches!(label, CalcitArgLabel::RestMark)));

  if has_variadic || args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    type_checking::check_method_call_arg_types_with_declared(
      head,
      &effective_user_call_schema(fn_info),
      declared_method,
      args,
      scope_types,
      &CallTypeCheckInfo {
        file_ns,
        def_name,
        call_location,
      },
      check_warnings,
    );
    return;
  }

  let trailing_options = fn_info
    .call_shape
    .trailing_optionals()
    .max(fn_info.args.marked_optional_count())
    .max(calcit::trailing_option_arg_count(&fn_info.arg_types, expected_count));
  let accepts_omission = trailing_options > 0 && (expected_count - trailing_options..=expected_count).contains(&actual_with_receiver);
  if expected_count != actual_with_receiver && !accepts_omission {
    gen_check_warning_code(
      format!(
        "[Error] Method `.{method_name}` expects {expected_count} args (including receiver), got {actual_with_receiver} in call at {file_ns}/{def_name}"
      ),
      "E_ARITY",
      file_ns,
      check_warnings,
    );
    return;
  }

  // Check argument types if available
  // method_args excludes receiver, but arg_types[0] is for receiver
  // So we need to skip the first type and check remaining args
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  let arg_types_without_receiver: Vec<Arc<CalcitTypeAnnotation>> = fn_info.arg_types.iter().skip(1).cloned().collect();
  if let Some(expected_receiver) = fn_info.arg_types.first() {
    type_value
      .as_ref()
      .compatible_with_bindings(expected_receiver.as_ref(), &mut bindings);
  }

  for (idx, (arg, expected_type)) in method_args.iter().zip(arg_types_without_receiver.iter()).enumerate() {
    if matches!(expected_type.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue; // No type constraint for this argument
    }

    if let Some(actual_type) = resolve_type_value(arg, scope_types) {
      let actual_type =
        type_checking::callback_tail_tuple_evidence(arg, &actual_type, expected_type, scope_types).unwrap_or(actual_type);
      // Compare types
      let method_generics = if fn_info.generics.is_empty() {
        declared_method_schema
          .resolve_to_fn()
          .map_or_else(Vec::new, |schema| schema.generics.as_ref().clone())
      } else {
        fn_info.generics.as_ref().clone()
      };
      if !method_arg_matches_with_bindings(
        &method_generics,
        fn_info.arg_types.first(),
        type_value.as_ref(),
        expected_type.as_ref(),
        actual_type.as_ref(),
        &mut bindings,
        scope_types,
      ) {
        let resolved_expected = expected_type.substitute_free_type_vars(&bindings);
        let expected_str = resolved_expected.describe();
        let actual_str = actual_type.as_ref().describe();
        let migration = if method_name.as_ref() == "apply" && matches!(type_value.as_ref(), CalcitTypeAnnotation::List(_)) {
          type_checking::LIST_APPLY_MIGRATION_HINT
        } else {
          ""
        };
        let mut message = format!(
          "[Error] Method `.{method_name}` arg {} expects type `{expected_str}`, but got `{actual_str}` in call at {file_ns}/{def_name}{migration}",
          idx + 2 // +2 because idx is 0-based and we skip receiver (arg 1)
        );
        let effect_mismatch = type_checking::callback_effect_mismatch_for_target(
          resolved_expected.as_ref(),
          actual_type.as_ref(),
          &format!("arg {} of `.{method_name}`", idx + 2),
          true,
        );
        if let Some(mismatch) = &effect_mismatch {
          type_checking::append_callback_effect_mismatch_message(&mut message, mismatch);
        }
        gen_check_warning_code_at_with_types_and_hint(
          message,
          "E_FN_ARG_TYPE_MISMATCH",
          file_ns,
          call_location.clone(),
          expected_str,
          actual_str,
          effect_mismatch.map(|mismatch| mismatch.hint),
          check_warnings,
        );
      }
    }
  }
  type_checking::check_fn_where_bounds(
    head,
    fn_info,
    args,
    &bindings,
    scope_types,
    &CallTypeCheckInfo {
      file_ns,
      def_name,
      call_location,
    },
    check_warnings,
  );
}

/// Method inputs and whether they rely on a receiver-specific callback relation.
pub(in super::super) struct MethodArgumentContext {
  pub(in super::super) argument_types: Vec<Arc<CalcitTypeAnnotation>>,
  /// The method result with the receiver's variables filled in.
  pub(in super::super) return_type: Arc<CalcitTypeAnnotation>,
  pub(in super::super) receiver_specialized: bool,
  pub(in super::super) callee_owned_generics: Vec<Arc<str>>,
}

/// Bind a method signature's receiver variables using independent receiver
/// evidence, shared by argument checking, result inference and query metadata.
pub(in super::super) fn method_receiver_bindings(
  receiver: &CalcitTypeAnnotation,
  signature: &CalcitFnTypeAnnotation,
  scope: Option<&ScopeTypes>,
) -> Option<HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>> {
  let expected = signature.arg_types.first().or(signature.rest_type.as_ref())?;
  let mut bindings = HashMap::new();
  if receiver.prove_with_bindings(expected, &mut bindings).is_proven() {
    return Some(bindings);
  }
  let mut proof = scope?.call_type_proof(&[], &[], &[]);
  proof.prove(receiver, expected).is_proven().then_some(bindings)
}

/// Resolve method inputs before callback bodies are checked, using the actual
/// implementation rather than inferring semantics from the method's spelling.
pub(in super::super) fn expected_method_argument_types(
  type_value: &CalcitTypeAnnotation,
  method_name: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<MethodArgumentContext> {
  let mut specialized_types = None;
  let mut method_def_ns: Option<Arc<str>> = None;
  let signature = if let Some(traits) = trait_list_for_receiver(type_value, scope_types) {
    selected_trait_method(&traits, method_name).map(|candidate| candidate.method_type)?
  } else {
    let impl_values = get_impls_from_type(type_value)?;
    let method_entry = find_method_entry_for_type(type_value, &impl_values, method_name)?;
    let method_value = match method_entry {
      Calcit::Import(import) => {
        method_def_ns = Some(import.ns.clone());
        resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id)
      }
      value => Some(value.clone()),
    };
    match method_value {
      Some(Calcit::Fn { info, .. }) => {
        if method_def_ns.is_none() {
          method_def_ns = Some(info.def_ns.clone());
        }
        specialized_types = type_checking::specialize_core_callback_expected_types(&info, args, scope_types, &info.arg_types);
      }
      Some(Calcit::Proc(proc)) => {
        if method_def_ns.is_none() {
          method_def_ns = Some(Arc::from(proc.get_ns_def().0));
        }
        if let Some(signature) = proc.get_type_signature() {
          specialized_types = type_checking::specialize_proc_callback_expected_types(proc, args, scope_types, &signature.arg_types);
        }
      }
      _ => {}
    }
    match method_entry {
      // Only callback relations belong here; ordinary builtin argument proof
      // must retain its existing diagnostic and navigation path.
      Calcit::Proc(proc) if specialized_types.is_some() => {
        let (namespace, definition) = proc.get_ns_def();
        let schema = program::lookup_def_schema(namespace, definition);
        if schema.as_function().is_some() {
          schema
        } else {
          type_inference::infer_static_type_from_expr(method_entry)?
        }
      }
      Calcit::Proc(_) => return None,
      Calcit::Import(import) => program::lookup_def_schema(&import.ns, &import.def),
      Calcit::Fn { info, .. } if info.def_ref.is_some() => program::lookup_def_schema(&info.def_ns, &info.name),
      Calcit::Fn { info, .. } => Arc::new(CalcitTypeAnnotation::Fn(Arc::new(CalcitFnTypeAnnotation {
        open_reason: Default::default(),
        cases: Default::default(),
        guard: None,
        runtime_arity: None,
        generics: info.generics.clone(),
        where_bounds: info.where_bounds.clone(),
        arg_types: info.arg_types.clone(),
        return_type: info.return_type.clone(),
        fn_kind: SchemaKind::Fn,
        rest_type: info.rest_type.clone(),
        features: Arc::new(HashSet::new()),
      }))),
      _ => type_inference::infer_type_from_expr(method_entry, scope_types)?,
    }
  };
  let fn_annotation = signature.as_function()?;
  let mut selected_case: Option<Arc<calcit::CalcitFnTypeAnnotation>> = None;
  if specialized_types.is_none()
    && !fn_annotation.cases.is_empty()
    && let Some(def_ns) = method_def_ns.as_deref()
    && let Some(case) = super::super::checked_call_contract::select_fn_case(fn_annotation, def_ns, args, scope_types)
    && let Some(instantiated) =
      super::super::checked_call_contract::instantiate_fn_case_expected_types(&case, def_ns, args, scope_types)
  {
    specialized_types = Some(type_checking::carry_callback_slot_features(&fn_annotation.arg_types, instantiated));
    selected_case = Some(case);
  }
  let bindings = method_receiver_bindings(type_value, fn_annotation, Some(scope_types))?;
  if specialized_types.is_none() {
    // A receiver starts the invocation; later input evidence can still keep
    // its shared payload open. Do not freeze the first input into a concrete
    // contract before the ordinary call proof sees the remaining operands.
    let mut generics = fn_annotation.generics.as_ref().clone();
    generics.extend(bindings.keys().cloned());
    let actual_types = args.iter().map(|arg| resolve_type_value(arg, scope_types)).collect::<Vec<_>>();
    let actual_context = actual_types.iter().flatten().cloned().collect::<Vec<_>>();
    let mut expected_context = fn_annotation.arg_types.clone();
    expected_context.extend(fn_annotation.rest_type.iter().cloned());
    let mut proof = scope_types.call_type_proof(&generics, &expected_context, &actual_context);
    type_inference::prepare_generic_call_inputs(
      &mut proof,
      &generics,
      &fn_annotation.arg_types,
      fn_annotation.rest_type.as_ref(),
      args
        .iter()
        .zip(&actual_types)
        .enumerate()
        .filter_map(|(index, (argument, actual))| {
          let expected = fn_annotation.arg_types.get(index).or(fn_annotation.rest_type.as_ref())?;
          Some((argument, actual.as_deref()?, expected.as_ref()))
        }),
    );
    proof.prove(type_value, fn_annotation.arg_types.first().or(fn_annotation.rest_type.as_ref())?);
    // An unbound callback output must not erase its independently known input.
    let bindings = generics
      .iter()
      .filter_map(|name| {
        proof
          .result(&CalcitTypeAnnotation::TypeVar(name.clone()))
          .map(|value| (name.clone(), value))
      })
      .collect::<HashMap<_, _>>();
    return Some(MethodArgumentContext {
      return_type: fn_annotation
        .return_type
        .substitute_type_vars_with_where_bounds(&bindings, &fn_annotation.where_bounds),
      receiver_specialized: false,
      callee_owned_generics: fn_annotation
        .generics
        .iter()
        .filter(|name| !bindings.contains_key(*name))
        .cloned()
        .collect(),
      argument_types: fn_annotation
        .arg_types
        .iter()
        .skip(1)
        .map(|arg| arg.substitute_type_vars_with_where_bounds(&bindings, &fn_annotation.where_bounds))
        .collect(),
    });
  }
  let generics_source = selected_case.as_deref().map_or(&fn_annotation.generics, |case| &case.generics);
  let where_bounds_source = selected_case
    .as_deref()
    .map_or(&fn_annotation.where_bounds, |case| &case.where_bounds);
  let return_template = selected_case
    .as_deref()
    .map_or(&fn_annotation.return_type, |case| &case.return_type);
  Some(MethodArgumentContext {
    return_type: return_template.substitute_type_vars_with_where_bounds(&bindings, where_bounds_source),
    receiver_specialized: specialized_types.is_some(),
    callee_owned_generics: generics_source
      .iter()
      .filter(|name| !bindings.contains_key(*name))
      .cloned()
      .collect(),
    argument_types: specialized_types
      .as_deref()
      .unwrap_or(&fn_annotation.arg_types)
      .iter()
      .skip(1)
      .map(|arg| arg.substitute_type_vars_with_where_bounds(&bindings, where_bounds_source))
      .collect(),
  })
}

pub(in super::super) fn reject_or_warn_on_dynamic_trait_call(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if file_ns == calcit::CORE_NS {
    return Ok(());
  }

  let Calcit::Method(method_name, calcit::MethodKind::Invoke(_) | calcit::MethodKind::ExternalInvoke(_)) = head else {
    return Ok(());
  };

  let Some(receiver) = args.first() else {
    return Ok(());
  };

  let receiver_type = resolve_type_value(receiver, scope_types);
  if receiver_type
    .as_ref()
    .is_some_and(|annotation| trait_list_for_receiver(annotation, scope_types).is_some())
  {
    return Ok(());
  }
  let Some(receiver_cause) = classify_dynamic_dispatch_receiver(receiver_type.as_deref(), current_function_has_js_ffi_feature()) else {
    return Ok(());
  };

  if strict_types_enabled()
    && should_emit_project_source_lint(file_ns)
    && let Some((receiver_requirement, helper_hint)) = dynamic_nominal_method_requirement(method_name.as_ref())
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "nominal method `.{method_name}` cannot be statically specialized because its receiver source is {}; provide a statically known {receiver_requirement} schema or call {helper_hint} at an explicit open boundary",
        receiver_cause.label(),
      ),
      "E_DYNAMIC_METHOD_DISPATCH",
      call_stack,
      head.get_location().or_else(|| receiver.get_location()),
    ));
  }

  if strict_types_enabled() && should_emit_project_source_lint(file_ns) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!(
        "method `.{method_name}` cannot be statically specialized because its receiver source is {}; {}",
        receiver_cause.label(),
        receiver_cause.migration(),
      ),
      "E_DYNAMIC_METHOD_DISPATCH",
      call_stack,
      head.get_location().or_else(|| receiver.get_location()),
    ));
  }

  let message = format!(
    "[Warn] method `.{method_name}` cannot be statically specialized in {file_ns}/{def_name} because its receiver source is {}; {}",
    receiver_cause.label(),
    receiver_cause.migration(),
  );

  if let Some(loc) = head.get_location().or_else(|| receiver.get_location()) {
    gen_check_warning_with_location_code(message, "P_DYNAMIC_METHOD_DISPATCH", loc, check_warnings);
  } else {
    gen_check_warning_code(message, "P_DYNAMIC_METHOD_DISPATCH", file_ns, check_warnings);
  }
  Ok(())
}

pub(in super::super) fn validate_explicit_trait_call(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !matches!(head, Calcit::Proc(CalcitProc::NativeTraitCall)) || !strict_types_enabled() || !should_emit_project_source_lint(file_ns)
  {
    return Ok(());
  }

  let reject = |code, message: String, location| {
    CalcitErr::use_msg_stack_location_with_code(CalcitErrKind::Type, message, code, call_stack, location)
  };
  let trait_def = match args.first() {
    Some(Calcit::Trait(definition)) => definition.as_ref().to_owned(),
    Some(Calcit::Import(import)) => match resolve_program_value_for_preprocess(&import.ns, &import.def, import.def_id) {
      Some(Calcit::Trait(definition)) => definition.as_ref().to_owned(),
      _ => {
        return Err(reject(
          "E_MISSING_TRAIT_IMPL",
          format!(
            "&trait-call requires a resolved trait definition, not `{}/{}`",
            import.ns, import.def
          ),
          head.get_location(),
        ));
      }
    },
    Some(local @ Calcit::Local(_)) => {
      match resolve_type_value(local, scope_types).and_then(|annotation| annotation.as_trait_definition().cloned()) {
        Some(definition) => definition,
        _ => {
          return Err(reject(
            "E_MISSING_TRAIT_IMPL",
            "&trait-call requires a statically resolved trait definition; this local value has no nominal trait identity".to_owned(),
            local.get_location().or_else(|| head.get_location()),
          ));
        }
      }
    }
    _ => {
      return Err(reject(
        "E_MISSING_TRAIT_IMPL",
        "&trait-call requires a statically resolved trait definition; a dynamic trait value does not prove dispatch".to_owned(),
        head.get_location(),
      ));
    }
  };
  let method_name = match args.get(1) {
    Some(Calcit::Tag(name)) => name.ref_str(),
    Some(Calcit::Symbol { sym, .. }) => sym.as_ref(),
    Some(Calcit::Str(name)) => name.as_ref(),
    _ => {
      return Err(reject(
        "E_MISSING_TRAIT_IMPL",
        "&trait-call requires a static method name".to_owned(),
        head.get_location(),
      ));
    }
  };
  if !trait_def.has_method(method_name) {
    return Err(reject(
      "E_UNKNOWN_METHOD",
      format!("trait {} does not define .{method_name}", trait_def.origin_label()),
      head.get_location(),
    ));
  }
  let method_type = trait_def
    .method_index(method_name)
    .and_then(|index| trait_def.method_types.get(index))
    .map(|annotation| resolve_trait_method_type(&trait_def, annotation.clone()));
  if let Some(signature) = method_type.as_deref().and_then(CalcitTypeAnnotation::as_function) {
    let method_args = args.skip(2).expect("trait and method operands were checked");
    let normalized;
    let (checked_args, checked_signature) = if method_args
      .iter()
      .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
    {
      normalized = expanded_call_contract(signature, &method_args).map_err(|operand| {
        reject(
          "E_CALL_ARGUMENT_UNPROVEN",
          format!("&trait-call {} .{method_name} cannot prove its spread against the selected method contract; expose the fixed arguments and a checked rest List", trait_def.origin_label()),
          operand.and_then(Calcit::get_location).or_else(|| head.get_location()),
        )
      })?;
      (&normalized.0, &normalized.1)
    } else {
      (&method_args, signature)
    };
    let actual_count = checked_args.len();
    let arity = checked_signature.call_arity();
    if !arity.accepts(actual_count) {
      return Err(reject(
        "E_ARITY",
        format!(
          "&trait-call {} .{method_name} expects {}..{} argument(s) including receiver, got {actual_count}",
          trait_def.origin_label(),
          arity.min,
          arity.max.map_or_else(|| "unbounded".to_owned(), |max| max.to_string())
        ),
        head.get_location(),
      ));
    }
    reject_strict_unproven_generic_relation(head, &method_args, signature, scope_types, file_ns, call_stack, head.get_location())?;
  }
  let receiver = args.get(2).ok_or_else(|| {
    reject(
      "E_ARITY",
      "&trait-call requires a receiver after its trait and method".to_owned(),
      head.get_location(),
    )
  })?;
  let receiver_type = resolve_type_value(receiver, scope_types).ok_or_else(|| {
    reject(
      "E_MISSING_TRAIT_IMPL",
      format!(
        "&trait-call {} .{method_name} has no proven receiver type; declare its schema or narrow the value",
        trait_def.origin_label()
      ),
      receiver.get_location().or_else(|| head.get_location()),
    )
  })?;
  let receiver_traits = trait_list_for_receiver(receiver_type.as_ref(), scope_types);
  if let Some(cause) = classify_dynamic_dispatch_receiver(Some(receiver_type.as_ref()), current_function_has_js_ffi_feature())
    && (!matches!(cause, DynamicDispatchReceiverCause::UnboundGeneric(_))
      || !(receiver_traits.is_some()
        || scope_types.proves_trait_bound(&receiver_type, &CalcitTypeAnnotation::trait_bound(Arc::new(trait_def.clone())))
        || trait_def.get_default(method_name).is_some()))
  {
    return Err(reject(
      "E_MISSING_TRAIT_IMPL",
      format!(
        "&trait-call {} .{method_name} cannot use {}; {}",
        trait_def.origin_label(),
        cause.label(),
        cause.migration()
      ),
      receiver.get_location().or_else(|| head.get_location()),
    ));
  }

  if receiver_traits.is_none()
    && let Some(union_def) = receiver_type.resolve_to_union()
  {
    if trait_def.get_default(method_name).is_some() || receiver_type.satisfies_trait_bound(&trait_def) {
      return Ok(());
    }
    let missing_members = union_def
      .checked_members()
      .ok()
      .map(|members| {
        members
          .iter()
          .filter(|member| !member.annotation.satisfies_trait_bound(&trait_def))
          .map(|member| member.annotation.describe())
          .collect::<Vec<_>>()
      })
      .unwrap_or_default();
    let detail = if missing_members.is_empty() {
      String::new()
    } else {
      format!(". Union members without impl: {}", missing_members.join(", "))
    };
    return Err(reject(
      "E_MISSING_TRAIT_IMPL",
      format!(
        "&trait-call {} .{method_name} has no implementation for receiver `{}`{detail}",
        trait_def.origin_label(),
        receiver_type.describe()
      ),
      receiver.get_location().or_else(|| head.get_location()),
    ));
  }

  let (matching_count, has_complete_trait_set, available_traits) = if let Some(traits) = receiver_traits {
    let reachable = reachable_dispatch_traits(&traits).unwrap_or(traits);
    let count = reachable
      .iter()
      .filter(|candidate| CalcitTypeAnnotation::trait_references_match(candidate, &trait_def))
      .count();
    let mut available = Vec::new();
    for candidate in &reachable {
      let label = candidate.origin_label();
      if !available.contains(&label) {
        available.push(label);
      }
    }
    (count, true, available)
  } else {
    let impls = get_impls_from_type(receiver_type.as_ref());
    let count = impls
      .as_deref()
      .unwrap_or_default()
      .iter()
      .filter(|candidate| {
        candidate
          .origin
          .as_deref()
          .is_some_and(|origin| CalcitTypeAnnotation::trait_references_match(origin, &trait_def))
      })
      .count();
    let mut available = Vec::new();
    if let Some(impls) = &impls {
      for candidate in impls {
        if let Some(origin) = &candidate.origin {
          let label = origin.origin_label();
          if !available.contains(&label) {
            available.push(label);
          }
        }
      }
    }
    let receiver_load_failed = if let CalcitTypeAnnotation::TypeRef(name, _) = receiver_type.as_ref()
      && let Some((ns, def)) = name.trim_start_matches('\'').trim_start_matches(':').rsplit_once('/')
    {
      runner::evaluate_symbol_from_program(def, ns, None, &CallStackList::default()).is_err()
    } else {
      false
    };
    let complete = !receiver_load_failed
      && (core_impl_list_symbol_from_type_annotation(receiver_type.as_ref()).is_some()
        || (impls.is_some() && type_inference::expr_has_complete_impls(receiver, receiver_type.as_ref(), scope_types)));
    (count, complete, available)
  };
  match matching_count {
    1 => Ok(()),
    0 if trait_def.get_default(method_name).is_some() => Ok(()),
    0 if has_complete_trait_set => {
      let available_summary = if available_traits.is_empty() {
        "none".to_owned()
      } else {
        available_traits.join(", ")
      };
      Err(reject(
        "E_MISSING_TRAIT_IMPL",
        format!(
          "&trait-call {} .{method_name} has no implementation for receiver `{}`. Implemented traits: {available_summary}",
          trait_def.origin_label(),
          receiver_type.describe()
        ),
        receiver.get_location().or_else(|| head.get_location()),
      ))
    }
    0 => Ok(()),
    _ => Err(reject(
      "E_DUPLICATE_TRAIT_IMPL",
      format!(
        "&trait-call {} .{method_name} has multiple implementations for receiver `{}`",
        trait_def.origin_label(),
        receiver_type.describe()
      ),
      receiver.get_location().or_else(|| head.get_location()),
    )),
  }
}
