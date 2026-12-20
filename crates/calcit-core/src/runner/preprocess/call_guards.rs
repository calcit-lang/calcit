use super::*;

/// A spread consumes one runtime List, independently of the callable's arity
/// or element contract. Reject contradictory evidence before any backend lowers it.
pub(super) fn reject_known_non_list_spreads(
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  let expected = CalcitTypeAnnotation::List(calcit::DYNAMIC_TYPE.clone());
  let mut arguments = args.iter();
  while let Some(marker) = arguments.next() {
    if !matches!(marker, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      continue;
    }
    let arg = arguments
      .next()
      .filter(|argument| !matches!(argument, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
      .ok_or_else(|| {
        CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Arity,
          "spread operand must be a List: expected a List after `&`, got no operand; pass a List containing the arguments intended for this call",
          "E_FN_ARG_TYPE_MISMATCH",
          call_stack,
          marker.get_location().or_else(|| call_location.clone()),
        )
      })?;
    if let Some(actual) = resolve_type_value(arg, scope_types)
      && actual.prove_with_bindings(&expected, &mut HashMap::new()).is_mismatch()
    {
      let hint = if matches!(actual.as_ref(), CalcitTypeAnnotation::Set(_)) {
        "convert the Set explicitly with `.to-list` before spreading"
      } else {
        "pass a List containing the arguments intended for this call"
      };
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "spread operand must be a List: expected `{}`, got `{}`; {hint}",
          expected.to_brief_string(),
          actual.to_brief_string(),
        ),
        "E_FN_ARG_TYPE_MISMATCH",
        call_stack,
        arg.get_location().or_else(|| call_location.clone()),
      ));
    }
  }
  Ok(())
}

pub(super) fn reject_pending_async_arguments(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let is_js_await = matches!(head, Calcit::Import(CalcitImport { ns, def, .. }) if matches!(ns.as_ref(), calcit::CORE_NS | crate::ffi_boundary::JS_FFI_NS) && def.as_ref() == "js-await")
    || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "js-await");
  if is_js_await {
    return Ok(());
  }
  if resolve_type_value(head, scope_types).as_deref().is_some_and(is_pending_async_value) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      format!("async invocation result is used without `js-await` as the receiver of `{head}`; await it first"),
      "E_ASYNC_INVOCATION_REQUIRES_AWAIT",
      call_stack,
      head.get_location(),
    ));
  }
  for (index, arg) in args.iter().enumerate() {
    if resolve_type_value(arg, scope_types).as_deref().is_some_and(is_pending_async_value) {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "async invocation result is used without `js-await` at argument {}; await it before passing it to `{head}`",
          index + 1
        ),
        "E_ASYNC_INVOCATION_REQUIRES_AWAIT",
        call_stack,
        arg.get_location().or_else(|| head.get_location()),
      ));
    }
  }
  Ok(())
}
