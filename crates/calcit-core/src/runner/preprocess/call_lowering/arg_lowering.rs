use super::*;

struct ExpectedArgContext {
  expected_type: Option<Arc<CalcitTypeAnnotation>>,
  struct_field: Option<(Arc<CalcitTypeAnnotation>, EdnTag, String)>,
  member_inputs: bool,
  method_generics: Option<Vec<Arc<str>>>,
  result_pattern: Option<Arc<CalcitTypeAnnotation>>,
}

pub(super) fn preprocess_call_arguments(
  head_form: &Calcit,
  args: &CalcitList,
  prepared_receiver: Option<Calcit>,
  ctx: &mut PreprocessContext<'_>,
) -> Result<(FingerVec<Calcit>, bool), CalcitErr> {
  // The type this call's own position expects names the Struct whose
  // fields a `{}` / struct literal fills, map entries under `Map K V`,
  // and payloads of generic enum constructors like `Some` / `Result` (D4, #2733, #3152).
  let offered = tail_context::peek_for_current().map(|expected| expected.annotation);
  let struct_hint = offered
    .as_ref()
    .filter(|_| matches!(head_form, Calcit::Proc(CalcitProc::NativeMap | CalcitProc::NativeStruct)))
    .and_then(|annotation| resolve_offered_struct_hint(Some(annotation)));
  let map_hint = if struct_hint.is_none() && matches!(head_form, Calcit::Proc(CalcitProc::NativeMap)) {
    resolve_offered_map_hint(offered.as_ref())
  } else {
    None
  };

  if matches!(head_form, Calcit::Proc(CalcitProc::NativeMap)) && (struct_hint.is_some() || map_hint.is_some()) {
    preprocess_map_literal_args(head_form, args, struct_hint.as_ref(), map_hint.as_ref(), ctx)
  } else {
    preprocess_general_call_args(head_form, args, prepared_receiver, offered.as_ref(), struct_hint.as_ref(), ctx)
  }
}

fn preprocess_map_literal_args(
  head_form: &Calcit,
  args: &CalcitList,
  struct_hint: Option<&(calcit::CalcitStructDef, Arc<CalcitTypeAnnotation>)>,
  map_hint: Option<&(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)>,
  ctx: &mut PreprocessContext<'_>,
) -> Result<(FingerVec<Calcit>, bool), CalcitErr> {
  let mut ys = CalcitList::new_inner_from(std::slice::from_ref(head_form));
  let mut has_spread = false;
  // Struct-aware or Map-aware literal preprocessing: iterate key-value pairs.
  let items: Vec<&Calcit> = args.iter().collect();
  for (i, item) in items.iter().enumerate() {
    if let Calcit::Syntax(CalcitSyntax::ArgSpread, _) = item {
      has_spread = true;
      ys = ys.push((*item).to_owned());
      continue;
    }
    let expected = if has_spread {
      None
    } else if let Some((struct_def, annotation)) = struct_hint {
      if i % 2 == 1
        && let Some(Calcit::Tag(key_tag)) = items.get(i - 1)
        && let Some(field_idx) = struct_def.fields.iter().position(|f| f == key_tag)
      {
        resolve_struct_field_type_by_index(annotation, field_idx).map(|field_ty| match field_ty.as_ref() {
          CalcitTypeAnnotation::Nullable(inner) => inner.clone(),
          _ => field_ty,
        })
      } else {
        None
      }
    } else if let Some((key_type, val_type)) = map_hint {
      let slot = if i % 2 == 0 { key_type } else { val_type };
      (!matches!(slot.as_ref(), CalcitTypeAnnotation::Dynamic)).then(|| slot.clone())
    } else {
      None
    };
    let set_host_nullish = struct_hint.is_none() && expected.as_ref().is_some_and(is_js_nullish_param);
    if set_host_nullish {
      HostSinkFrame::set_current_arg_host_nullish(true);
    }
    let form = preprocess_argument_with_context(
      item,
      expected.as_ref().map(|annotation| (annotation, false, &[][..])),
      ctx.scope_defs,
      ctx.scope_types,
      ctx.file_ns,
      ctx.check_warnings,
      ctx.call_stack,
    );
    if set_host_nullish {
      HostSinkFrame::set_current_arg_host_nullish(false);
    }
    ys = ys.push(form?);
  }
  Ok((ys, has_spread))
}

fn preprocess_general_call_args(
  head_form: &Calcit,
  args: &CalcitList,
  mut prepared_receiver: Option<Calcit>,
  offered: Option<&Arc<CalcitTypeAnnotation>>,
  struct_hint: Option<&(calcit::CalcitStructDef, Arc<CalcitTypeAnnotation>)>,
  ctx: &mut PreprocessContext<'_>,
) -> Result<(FingerVec<Calcit>, bool), CalcitErr> {
  let mut ys = CalcitList::new_inner_from(std::slice::from_ref(head_form));
  let mut has_spread = false;

  let callable_contract = resolve_type_value(head_form, ctx.scope_types).and_then(|annotation| annotation.resolve_to_fn());
  let mut callable_bindings = pregather_output_only_generics(callable_contract.as_deref(), args, ctx.scope_types);

  let complete_struct_literal = matches!(head_form, Calcit::Proc(CalcitProc::NativeStruct))
    && args.len() % 2 == 1
    && !args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)));
  let (callable_arg_order, callable_reordered) = if !matches!(head_form, Calcit::Proc(_) | Calcit::Method(..))
    && let Some(signature) = callable_contract.as_ref()
  {
    compute_generic_arg_preprocess_order(
      args,
      &signature.generics,
      &signature.arg_types,
      signature.rest_type.as_ref(),
      &callable_bindings,
      contextual_generic_typing_enabled(),
      ctx.scope_defs,
      ctx.scope_types,
    )
  } else {
    ((0..args.len()).collect(), false)
  };
  let mut processed_callable_args: Vec<Option<Calcit>> = if callable_reordered { vec![None; args.len()] } else { Vec::new() };

  for arg_idx in callable_arg_order {
    let a = &args[arg_idx];
    if let Calcit::Syntax(CalcitSyntax::ArgSpread, _) = a {
      has_spread = true;
      ys = ys.push(a.to_owned());
      continue;
    }
    if let Some(method_pair) = try_preprocess_defimpl_method_pair(head_form, has_spread, ys.len(), a, ctx)? {
      ys = ys.push(method_pair);
      continue;
    }
    // A retired method reports its migration before the callback is
    // checked against a contract that no longer exists.
    if ys.len() == 2
      && let Calcit::Method(name, calcit::MethodKind::Invoke(_)) = head_form
      && let Some(receiver_type) = ys.get(1).and_then(|receiver| resolve_type_value(receiver, ctx.scope_types))
    {
      reject_retired_method_call(receiver_type.as_ref(), name, ctx.call_stack, ctx.call_location.clone())?;
    }

    let expected_ctx = derive_expected_arg_context(
      head_form,
      has_spread,
      &ys,
      a,
      arg_idx,
      offered,
      struct_hint,
      callable_contract.as_deref(),
      &callable_bindings,
      ctx,
    )?;

    let has_callback_contract = callable_contract.is_some()
      || matches!(head_form, Calcit::Method(_, calcit::MethodKind::Invoke(_)))
      || matches!(
        head_form,
        Calcit::Proc(
          CalcitProc::NativeStruct
            | CalcitProc::NativeNamedEnumNew
            | CalcitProc::Recur
            | CalcitProc::Sort
            | CalcitProc::NativeListSort
            | CalcitProc::Foldl
            | CalcitProc::NativeMapFoldKv
            | CalcitProc::NativeListFoldl
            | CalcitProc::NativeListFoldlShortcut
        )
      );
    // A parameter declared `JsNullish` accepts nil as its contract,
    // the same as a direct JS host argument.
    HostSinkFrame::set_current_arg_host_nullish(
      !has_spread
        && callable_contract.as_ref().is_some_and(|signature| {
          expected_param_type_at(&signature.arg_types, signature.rest_type.as_ref(), arg_idx)
            .as_ref()
            .is_some_and(is_js_nullish_param)
        }),
    );
    let warnings_before = ctx.check_warnings.borrow().len();
    let direct_tag_position = match head_form {
      Calcit::Proc(CalcitProc::NativeStruct) if complete_struct_literal && matches!(a, Calcit::Tag(_)) => expected_ctx
        .struct_field
        .as_ref()
        .map(|(_, owner, field)| format!("field `:{field}` of struct `{owner}`").into()),
      Calcit::Proc(CalcitProc::NativeNamedEnumNew) => Some(Cow::Borrowed("variant payload")),
      Calcit::Method(_, calcit::MethodKind::Invoke(_)) => Some(Cow::Borrowed("method argument")),
      Calcit::Proc(CalcitProc::Recur) => Some(Cow::Borrowed("recur argument")),
      _ if callable_contract.is_some() => Some(Cow::Borrowed("argument of a local function")),
      _ => None,
    };
    let result = if let Some(receiver) = prepared_receiver.take() {
      Ok(receiver)
    } else if has_callback_contract {
      let callee_generics = expected_ctx
        .method_generics
        .as_deref()
        .or_else(|| callable_contract.as_ref().map(|signature| signature.generics.as_slice()))
        .unwrap_or(&[]);
      // A callback whose result the call's expected type already
      // names sees that result in its return position (#2733).
      let offered_bindings = expected_ctx
        .result_pattern
        .as_ref()
        .and_then(|pattern| contextual_offered_result_bindings(offered_call_result().as_ref(), pattern));
      let offered_slot =
        offered_value_slot(offered_bindings.as_ref(), expected_ctx.expected_type.as_ref()).filter(|_| !matches!(a, Calcit::Tag(_)));
      let offered_fn_inputs = offered_callback_inputs(offered_bindings.as_ref(), expected_ctx.expected_type.as_ref());
      let offered_return = offered_callback_return(offered_bindings.as_ref(), expected_ctx.expected_type.as_ref());
      let offered_expected = offered_slot
        .as_ref()
        .or(offered_fn_inputs.as_ref())
        .or(expected_ctx.expected_type.as_ref());
      let redundant_hint = if let Some(unhinted_a) = strip_source_fn_hint_from_expr(a) {
        let ind_ctx = derive_expected_arg_context(
          head_form,
          has_spread,
          &ys,
          &unhinted_a,
          arg_idx,
          offered,
          struct_hint,
          callable_contract.as_deref(),
          &callable_bindings,
          ctx,
        )?;
        let ind_binders = ind_ctx
          .method_generics
          .as_deref()
          .or_else(|| callable_contract.as_ref().map(|signature| signature.generics.as_slice()))
          .unwrap_or(&[]);
        let ind_offered_bindings = ind_ctx
          .result_pattern
          .as_ref()
          .and_then(|pattern| contextual_offered_result_bindings(offered_call_result().as_ref(), pattern));
        let ind_offered_slot =
          offered_value_slot(ind_offered_bindings.as_ref(), ind_ctx.expected_type.as_ref()).filter(|_| !matches!(a, Calcit::Tag(_)));
        let ind_offered_fn_inputs = offered_callback_inputs(ind_offered_bindings.as_ref(), ind_ctx.expected_type.as_ref());
        let ind_offered_return = offered_callback_return(ind_offered_bindings.as_ref(), ind_ctx.expected_type.as_ref());
        let ind_expected = ind_offered_slot
          .as_ref()
          .or(ind_offered_fn_inputs.as_ref())
          .or(ind_ctx.expected_type.as_ref());
        if ind_expected != offered_expected || ind_binders != callee_generics || ind_offered_return != offered_return {
          redundant_hint_context_from_expected(ind_expected, ind_binders, ind_offered_return)
        } else {
          RedundantHintContext::SameAsExpected
        }
      } else {
        RedundantHintContext::SameAsExpected
      };
      preprocess_argument_with_offered_return_and_hint_context(
        a,
        offered_expected.map(|annotation| (annotation, expected_ctx.member_inputs, callee_generics)),
        offered_return,
        redundant_hint,
        direct_tag_position.map(|position| (position, ctx.call_location.clone())),
        ctx.scope_defs,
        ctx.scope_types,
        ctx.file_ns,
        ctx.check_warnings,
        ctx.call_stack,
      )
    } else {
      preprocess_expr(a, ctx.scope_defs, ctx.scope_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack)
    };
    HostSinkFrame::set_current_arg_host_nullish(false);
    let form = result?;

    // An empty seed such as `(#{})` gives the accumulator no element
    // type. When the callback widens it, check the callback again with
    // the widened accumulator so the fold proves that type (#2646).
    let is_fold = match head_form {
      Calcit::Proc(CalcitProc::Foldl | CalcitProc::NativeListFoldl | CalcitProc::NativeMapFoldKv) => true,
      Calcit::Method(name, calcit::MethodKind::Invoke(_)) => matches!(name.as_ref(), "foldl" | "fold"),
      _ => false,
    };
    let form = match widened_fold_accumulator(is_fold, &ys, expected_ctx.expected_type.as_ref(), &form, ctx.scope_types) {
      Some(widened) => {
        ctx.check_warnings.borrow_mut().truncate(warnings_before);
        redundant_hint::with_suppressed(|| {
          preprocess_argument_with_context(
            a,
            Some((&widened, expected_ctx.member_inputs, &[])),
            ctx.scope_defs,
            ctx.scope_types,
            ctx.file_ns,
            ctx.check_warnings,
            ctx.call_stack,
          )
        })?
      }
      None => form,
    };

    // Specialize callback context using proven preceding inputs.
    // Nested Dynamic preserves known container shape, not concrete members.
    if !has_spread
      && let Some(signature) = callable_contract.as_ref()
      && let Some(expected) = expected_param_type_at(&signature.arg_types, signature.rest_type.as_ref(), arg_idx)
      && !empty_container_has_no_type_evidence(&form, expected.as_ref())
      && let Some(actual) = resolve_type_value(&form, ctx.scope_types)
    {
      let mut candidate = callable_bindings.clone();
      if actual.prove_with_bindings(expected.as_ref(), &mut candidate).is_proven() {
        // A bare open payload supplies no contextual parameter evidence.
        // Keep structured bindings such as Map<Tag, Dynamic> intact.
        candidate.retain(|name, value| {
          callable_bindings.contains_key(name)
            || !matches!(value.as_ref(), CalcitTypeAnnotation::Dynamic)
            || !matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic)
        });
        callable_bindings = candidate;
      }
    }

    if callable_reordered {
      processed_callable_args[arg_idx] = Some(form);
    } else {
      ys = ys.push(form);
    }

    // Once the receiver is known, an external-object method hands
    // its remaining arguments to JS.
    if !callable_reordered
      && ys.len() == 2
      && matches!(head_form, Calcit::Method(_, calcit::MethodKind::Invoke(_)))
      && let Some(receiver_type) = ys.get(1).and_then(|receiver| resolve_type_value(receiver, ctx.scope_types))
      && trait_list_for_receiver(receiver_type.as_ref(), ctx.scope_types)
        .is_some_and(|traits| traits.iter().any(|trait_def| trait_is_external_object(trait_def.as_ref())))
    {
      HostSinkFrame::mark_current_sink();
    }
  }

  if callable_reordered {
    for form in processed_callable_args.into_iter().flatten() {
      ys = ys.push(form);
    }
  }

  Ok((ys, has_spread))
}

/// A later ordinary argument can be the only evidence for a type variable
/// returned by an earlier callback (for example `Fn() -> T, T`). Gather that
/// evidence before constructing callback context so the callback body cannot
/// choose `T` by source order.
fn pregather_output_only_generics(
  callable_contract: Option<&CalcitFnTypeAnnotation>,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> {
  let mut callable_bindings = HashMap::new();
  let Some(signature) = callable_contract else {
    return callable_bindings;
  };
  if signature.generics.is_empty() || args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    return callable_bindings;
  }
  let output_only = pregathered_call_generics(&signature.generics, &signature.arg_types, signature.rest_type.as_ref());
  if output_only.is_empty() {
    return callable_bindings;
  }
  for (index, arg) in args.iter().enumerate() {
    let Some(expected) = signature.arg_types.get(index).or(signature.rest_type.as_ref()) else {
      continue;
    };
    if expected.any_component(|part| part.resolve_to_nonoptional_fn().is_some())
      || empty_container_has_no_type_evidence(arg, expected.as_ref())
    {
      continue;
    }
    let Some(actual) = resolve_type_value(arg, scope_types) else {
      continue;
    };
    if actual.contains_type_var() || matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic) {
      continue;
    }
    let mut candidate = callable_bindings.clone();
    if actual.as_ref().prove_with_bindings(expected.as_ref(), &mut candidate).is_proven()
      && candidate.keys().all(|name| signature.generics.contains(name))
    {
      candidate.retain(|name, _| callable_bindings.contains_key(name) || output_only.contains(name));
      callable_bindings = candidate;
    }
  }
  callable_bindings
}

fn try_preprocess_defimpl_method_pair(
  head_form: &Calcit,
  has_spread: bool,
  ys_len: usize,
  arg: &Calcit,
  ctx: &mut PreprocessContext<'_>,
) -> Result<Option<Calcit>, CalcitErr> {
  if has_spread || !matches!(head_form, Calcit::Proc(CalcitProc::NativeImplNew)) || ys_len < 2 {
    return Ok(None);
  }
  let Calcit::List(pair_items) = arg else {
    return Ok(None);
  };
  if pair_items.len() != 3 {
    return Ok(None);
  }
  let Some(Calcit::Tag(method_tag)) = pair_items.get(1) else {
    return Ok(None);
  };
  let Some(expected_fn) = session::with_session(|s| {
    s.flags
      .defimpl_method_context
      .borrow()
      .as_ref()
      .and_then(|defimpl_ctx| defimpl_ctx.methods.get(method_tag.ref_str()).cloned())
  }) else {
    return Ok(None);
  };

  let _nested_defimpl = DefimplContextScope::enter(None);
  let p0 = preprocess_expr(
    &pair_items[0],
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  let p1 = preprocess_expr(
    &pair_items[1],
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  // A body `hint-fn` in this method value names the implementing
  // type as `Self`, so it is an implicit generic of that hint.
  let method_value = if matches!(
    &pair_items[2],
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if ctx.scope_defs.contains(sym))
  ) {
    pair_items[2].clone()
  } else {
    crate::builtins::meta::with_implicit_self_generic_in_method_hint(&pair_items[2])
  };
  let p2 = if let Some(signature) = expected_fn.resolve_to_fn() {
    let mut context = callback_parameter_context(signature, false, &[]);
    context.check_return = true;
    let _tail = offer_callback(Some(context));
    preprocess_expr(
      &method_value,
      ctx.scope_defs,
      ctx.scope_types,
      ctx.file_ns,
      ctx.check_warnings,
      ctx.call_stack,
    )?
  } else {
    preprocess_argument_with_context(
      &method_value,
      Some((&expected_fn, false, &[])),
      ctx.scope_defs,
      ctx.scope_types,
      ctx.file_ns,
      ctx.check_warnings,
      ctx.call_stack,
    )?
  };
  Ok(Some(Calcit::from(vec![p0, p1, p2])))
}

#[allow(clippy::too_many_arguments)]
fn derive_expected_arg_context(
  head_form: &Calcit,
  has_spread: bool,
  ys: &FingerVec<Calcit>,
  arg: &Calcit,
  arg_idx: usize,
  offered: Option<&Arc<CalcitTypeAnnotation>>,
  struct_hint: Option<&(calcit::CalcitStructDef, Arc<CalcitTypeAnnotation>)>,
  callable_contract: Option<&CalcitFnTypeAnnotation>,
  callable_bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  ctx: &mut PreprocessContext<'_>,
) -> Result<ExpectedArgContext, CalcitErr> {
  // Prefix methods share the receiver-specialized callback contract
  // used by postfix methods. Process the receiver before deriving it.
  let mut member_inputs = false;
  let mut method_generics = None;
  // The callee's result in terms of the variables its parameters use.
  let mut result_pattern = None;

  let struct_field = if !has_spread
    && matches!(head_form, Calcit::Proc(CalcitProc::NativeStruct))
    && ys.len() >= 3
    && ys.len() % 2 == 1
    && let Some(prototype) = ys.get(1)
    && let Some(field) = ys.get(ys.len() - 1).and_then(struct_constructor_field_name)
  {
    resolve_struct_value(prototype, ctx.scope_types).and_then(|value| {
      let index = value.struct_ref.fields.iter().position(|candidate| candidate.ref_str() == field)?;
      let expected = struct_hint
        .filter(|(definition, _)| value.struct_ref.same_nominal_definition(definition))
        .and_then(|(_, annotation)| resolve_struct_field_type_by_index(annotation, index))
        .or_else(|| {
          let field_type = value.struct_ref.field_types.get(index)?.clone();
          Some(
            match value.struct_ref.definition_ref.as_deref().and_then(|name| name.rsplit_once('/')) {
              Some((declaring_ns, _)) => resolve_namespace_type_refs_for_body(field_type, declaring_ns),
              None => field_type,
            },
          )
        })?;
      let expected = match expected.as_ref() {
        CalcitTypeAnnotation::Nullable(inner) => inner.clone(),
        _ => expected,
      };
      Some((expected, value.struct_ref.name.clone(), field.to_owned()))
    })
  } else {
    None
  };

  let expected_type = if let Some((annotation, _, _)) = &struct_field {
    Some(annotation.clone())
  } else if !has_spread
    && matches!(head_form, Calcit::Proc(CalcitProc::NativeNamedEnumNew))
    && ys.len() >= 3
    && let (Some(enum_arg), Some(Calcit::Tag(tag))) = (ys.get(1), ys.get(2))
  {
    // A variant payload declares its type like a Struct field or a
    // function input, so an inline lambda there gets it too (#2644).
    // Generic enum constructors (Some / Result / custom enums) also
    // instantiate their payload from the offered expected enum type (#3152).
    type_inference::resolve_enum_value(enum_arg, ctx.scope_types)
      .and_then(|enum_def| contextual_enum_payload_type(offered, &enum_def, tag.ref_str(), ys.len() - 3))
  } else if !has_spread
    && let Calcit::Method(name, calcit::MethodKind::Invoke(_)) = head_form
    && let Some(receiver) = ys.get(1)
    && let Some(receiver_type) = resolve_type_value(receiver, ctx.scope_types)
  {
    let mut contextual_args = ys.iter().skip(1).cloned().collect::<Vec<_>>();
    // The method argument cannot establish its own enum type from a bare tag.
    if !matches!(arg, Calcit::Tag(_)) {
      contextual_args.push(resolve_callback_constructor(
        arg,
        ctx.scope_defs,
        ctx.scope_types,
        ctx.file_ns,
        ctx.check_warnings,
        ctx.call_stack,
      )?);
    }
    expected_method_argument_types(
      receiver_type.as_ref(),
      name,
      &CalcitList::from(contextual_args.as_slice()),
      ctx.scope_types,
    )
    .and_then(|context| {
      member_inputs = context.receiver_specialized;
      method_generics = Some(context.callee_owned_generics);
      result_pattern = Some(context.return_type);
      context.argument_types.get(ys.len() - 2).cloned()
    })
  } else if !has_spread
    && ys.len() == 2
    && let Calcit::Proc(proc @ (CalcitProc::Sort | CalcitProc::NativeListSort)) = head_form
    && let Some(receiver) = ys.get(1)
    && let Some(signature) = proc.get_type_signature()
  {
    // Use the same list member contract as the later proc argument check.
    let candidate_args = CalcitList::from(&[receiver.to_owned(), arg.to_owned()]);
    type_checking::specialize_proc_callback_expected_types(*proc, &candidate_args, ctx.scope_types, &signature.arg_types).and_then(
      |types| {
        member_inputs = true;
        types.get(1).cloned()
      },
    )
  } else if !has_spread
    && let Calcit::Proc(
      proc @ (CalcitProc::Foldl | CalcitProc::NativeMapFoldKv | CalcitProc::NativeListFoldl | CalcitProc::NativeListFoldlShortcut),
    ) = head_form
    && ys.len()
      == if matches!(proc, CalcitProc::Foldl | CalcitProc::NativeListFoldl | CalcitProc::NativeMapFoldKv) {
        3
      } else {
        4
      }
    && let (Some(receiver), Some(initial)) = (ys.get(1), ys.get(2))
    && let Some(signature) = proc.get_type_signature()
  {
    let mut candidate_args = vec![receiver.to_owned(), initial.to_owned()];
    if let Some(default) = ys.get(3) {
      candidate_args.push(default.to_owned());
    }
    candidate_args.push(arg.to_owned());
    let candidate_args = CalcitList::from(candidate_args.as_slice());
    type_checking::specialize_proc_callback_expected_types(*proc, &candidate_args, ctx.scope_types, &signature.arg_types).and_then(
      |types| {
        member_inputs = true;
        types.last().cloned()
      },
    )
  } else if !has_spread && matches!(head_form, Calcit::Proc(CalcitProc::Recur)) {
    // A tail transfer supplies the parameters of its lexical
    // function, so each operand is written in a typed position.
    ctx
      .scope_types
      .recur_parameter(ys.len() - 1)
      .filter(|parameter| {
        !matches!(parameter.as_ref(), CalcitTypeAnnotation::Dynamic)
          && !parameter.contains_type_var()
          && !type_inference::has_inferred_empty_slot(parameter)
      })
      .cloned()
  } else if !has_spread {
    // A local/indirect callable has the same input contract as a named
    // function. Supply it before checking an inline callback body;
    // do not invent a signature for an open Fn/DynFn value.
    callable_contract.and_then(|signature| {
      member_inputs = !callable_bindings.is_empty();
      result_pattern = Some(signature.return_type.substitute_type_vars(callable_bindings));
      expected_param_type_at(&signature.arg_types, signature.rest_type.as_ref(), arg_idx)
        .map(|expected| expected.substitute_type_vars(callable_bindings))
    })
  } else {
    None
  };

  Ok(ExpectedArgContext {
    expected_type,
    struct_field,
    member_inputs,
    method_generics,
    result_pattern,
  })
}
