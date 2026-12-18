use super::super::*;
use super::codec_forms::desugar_decoder_type_form;
use super::type_syntax::qualify_assert_type_form;

pub(in super::super) fn is_proven_any_box_type(ty: &CalcitTypeAnnotation) -> bool {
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
      .with_code("E_ARITY"),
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
      .with_code("E_ARITY"),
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
      "E_ANY_OPEN_TYPE",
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
      "E_SYNTAX"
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
