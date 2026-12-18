use super::*;

/// Check local function call argument types when the local has a known Fn type,
/// and rewrite untyped enum args to named enums when expected.
pub(super) fn check_local_callable_call(
  head_form: &Calcit,
  processed_args: &CalcitList,
  ys: &mut FingerVec<Calcit>,
  def_name: &Arc<str>,
  call_info: &CallTypeCheckInfo<'_>,
  ctx: &mut PreprocessContext<'_>,
) -> Result<(), CalcitErr> {
  let Some(Calcit::Local(local)) = ys.first() else {
    return Ok(());
  };

  let local_sym = local.sym.clone();
  let local_type_info = local.type_info.clone();
  let local_type = if matches!(*local_type_info, CalcitTypeAnnotation::Dynamic) {
    ctx.scope_types.get(&local_sym).cloned()
  } else {
    Some(local_type_info)
  };

  if let Some(ref ty) = local_type
    && let Some(fn_annot) = ty.resolve_to_fn()
    && let Some(rewritten) =
      try_rewrite_local_fn_enum_args_to_named_enums(&fn_annot, &local_sym, processed_args, ctx.file_ns, def_name, ctx.check_warnings)
  {
    let mut rebuilt = CalcitList::new_inner_from(&[ys.first().unwrap().to_owned()]);
    for (item, original) in rewritten.iter().zip(processed_args.iter()) {
      if item != original
        && let Calcit::List(constructor) = item
        && matches!(constructor.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew)))
      {
        let constructor_args = constructor.drop_left();
        reject_strict_unproven_enum_payload(
          &constructor_args,
          ctx.scope_types,
          ctx.file_ns,
          ctx.call_stack,
          call_info.call_location.clone(),
        )?;
        check_enum_construction(&constructor_args, ctx.scope_types, ctx.file_ns, def_name, ctx.check_warnings);
      }
      rebuilt = rebuilt.push(item.to_owned());
    }
    *ys = rebuilt;
  }

  if let Some(Calcit::Local(local)) = ys.first() {
    let updated_args = CalcitList::from(ys.drop_left());
    if let Some(local_type) = local_type
      && let Some(signature) = local_type.resolve_to_fn()
    {
      reject_strict_dynamic_nominal_argument(head_form, &updated_args, &signature, ctx.scope_types, ctx.file_ns, ctx.call_stack)?;
      reject_strict_unproven_generic_relation(
        head_form,
        &updated_args,
        &signature,
        ctx.scope_types,
        ctx.file_ns,
        ctx.call_stack,
        call_info.call_location.clone(),
      )?;
    }
    check_local_fn_call_arg_types(head_form, local, &updated_args, ctx.scope_types, call_info, ctx.check_warnings);
    recheck_let_lambda_call(
      local,
      &updated_args,
      ctx.scope_types,
      ctx.file_ns,
      ctx.check_warnings,
      ctx.call_stack,
      call_info.call_location.as_ref(),
    )?;
  }
  Ok(())
}

/// A computed head, such as a dereferenced callback, owes the same
/// argument proof as a local with that signature.
pub(super) fn check_computed_head_call(
  ys: &FingerVec<Calcit>,
  call_info: &CallTypeCheckInfo<'_>,
  ctx: &PreprocessContext<'_>,
) -> Result<(), CalcitErr> {
  if let Some(head @ Calcit::List(_)) = ys.first()
    && let Some(signature) = resolve_type_value(head, ctx.scope_types).and_then(|annotation| annotation.resolve_to_fn())
  {
    let updated_args = CalcitList::from(ys.drop_left());
    reject_strict_dynamic_nominal_argument(head, &updated_args, &signature, ctx.scope_types, ctx.file_ns, ctx.call_stack)?;
    reject_strict_unproven_generic_relation(
      head,
      &updated_args,
      &signature,
      ctx.scope_types,
      ctx.file_ns,
      ctx.call_stack,
      call_info.call_location.clone(),
    )?;
    type_checking::check_resolved_fn_call_arg_types(
      head,
      &signature,
      &head.to_string(),
      &updated_args,
      ctx.scope_types,
      call_info,
      ctx.check_warnings,
    );
  }
  Ok(())
}

pub(super) fn finalize_method_or_executable_call(
  mut ys: FingerVec<Calcit>,
  processed_args: &CalcitList,
  has_spread: bool,
  call_info: &CallTypeCheckInfo<'_>,
  ctx: &mut PreprocessContext<'_>,
) -> Result<Calcit, CalcitErr> {
  if let Some(call_head) = ys.first()
    && let Some(qualified_call) =
      qualify_trait_bound_method_call(call_head, processed_args, ctx.scope_types, ctx.file_ns, call_info.def_name)
  {
    return Ok(qualified_call);
  }

  if !has_spread
    && let Some(call_head) = ys.first()
    && let Some(optimized_call) = try_inline_trait_call(call_head, processed_args, ctx.scope_types, call_info, ctx.call_stack)?
  {
    return Ok(optimized_call);
  }

  if let Some(call_head) = ys.first()
    && let Some(lowered) = try_inline_and_lower_method_call(
      call_head,
      processed_args,
      ctx.scope_defs,
      ctx.scope_types,
      ctx.file_ns,
      call_info,
      ctx.call_location.clone(),
      ctx.call_stack,
    )?
  {
    return Ok(lowered);
  }

  if has_spread {
    ys = ys.prepend(Calcit::Syntax(CalcitSyntax::CallSpread, ctx.file_ns.into()));
    Ok(Calcit::from(CalcitList::List(ys)))
  } else {
    let items = ys.to_vec();
    let kind = classify_number_binary_call(&items[0], &items[1..], ctx.scope_types);
    Ok(Calcit::from(CalcitList::executable(items, kind)))
  }
}
