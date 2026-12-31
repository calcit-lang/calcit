use super::*;

mod arg_lowering;
mod fn_and_method_finalize;
mod post_arg_checks;
mod proc_calls;
mod syntax_and_tag;

#[cfg(test)]
pub(super) use super::known_call_lowering::{
  compute_generic_arg_preprocess_order, contextual_enum_payload_type, offered_callback_inputs, resolve_offered_map_hint,
};

pub(super) fn preprocess_list_call(
  xs: &Arc<CalcitList>,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let result = preprocess_list_call_at(
    xs,
    scope_defs,
    scope_types,
    file_ns,
    check_warnings,
    call_stack,
    derive_list_call_expr_location(xs),
  )?;
  if matches!(xs.call_kind(), CalcitCallKind::LoweredUnionPredicate)
    && let Calcit::List(items) = result
  {
    return Ok(Calcit::from(CalcitList::executable(
      items.to_vec(),
      CalcitCallKind::LoweredUnionPredicate,
    )));
  }
  Ok(result)
}

fn preprocess_list_call_at(
  xs: &Arc<CalcitList>,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<Calcit, CalcitErr> {
  let head = &xs[0];
  if matches!(head, Calcit::Symbol { .. } | Calcit::Import(_))
    && let Some((macro_id, info)) = source_replay::Scope::retained_static_callee(xs)
  {
    return preprocess_macro_call(
      &info,
      &macro_id,
      xs,
      &xs.drop_left(),
      grab_def_name(head).as_ref(),
      PreprocessContext {
        scope_defs,
        scope_types,
        file_ns,
        check_warnings,
        call_stack,
        call_location,
      },
    );
  }

  let mut ctx = PreprocessContext {
    scope_defs,
    scope_types,
    file_ns,
    check_warnings,
    call_stack,
    call_location,
  };

  let (head_form, args) = resolve_call_head(xs, head, &mut ctx)?;
  let (head_form, args, prepared_receiver, direct_method_call) = unwrap_direct_invoke_method(head_form, args, &mut ctx)?;
  let args = prepare_nominal_decl_args(&head_form, args, &mut ctx)?;
  let def_name = derive_call_def_name(head, &args, direct_method_call, ctx.call_location.as_ref(), ctx.call_stack);

  // `struct-match` expands all nominal branches before runtime guards select
  // one. Branch locals can temporarily carry the scrutinee's type while the
  // generated code is preprocessed, so validating those generated probes here
  // would report fields from the non-selected Struct variants as source errors.
  let inside_struct_match_expansion = ctx
    .call_stack
    .as_list()
    .iter()
    .any(|frame| matches!(frame.kind, StackKind::Macro) && frame.def.as_ref() == "struct-match");
  let call_info = CallTypeCheckInfo {
    file_ns: ctx.file_ns,
    def_name: &def_name,
    call_location: ctx.call_location.clone(),
  };

  check_call_head_guards(&head_form, &args, &ctx)?;

  let has_anonymous_definition_marker = matches!(args.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "_");
  if has_anonymous_definition_marker && is_constructor_named(&head_form, "%{}") {
    return lower_anonymous_struct_constructor(head, &args, &mut ctx);
  }

  if let Some(lowered) = try_preprocess_tag_access_head(
    &head_form,
    &args,
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    &def_name,
    ctx.check_warnings,
    ctx.call_stack,
  )? {
    return Ok(lowered);
  }

  // === Postfix struct field access / method call detection ===
  // Pattern: (expr :field) where expr has a known struct type -> rewrite to (.-field expr)
  // Pattern: (expr .method args...) where expr has a known struct/enum/trait type -> rewrite to (.method expr args...)
  // When type is unknown (Dynamic), silently fall through -- :tag / .method may be normal arguments.
  if let Some(rewritten) = try_rewrite_struct_enum_constructor_head_call(
    &head_form,
    &args,
    ctx.scope_types,
    ctx.file_ns,
    &def_name,
    ctx.check_warnings,
    ctx.call_stack,
  )? {
    // The lowered constructor stands in the sugar's position.
    let _tail = tail_context::TailScope::forward();
    return preprocess_expr(
      &rewritten,
      ctx.scope_defs,
      ctx.scope_types,
      ctx.file_ns,
      ctx.check_warnings,
      ctx.call_stack,
    );
  }

  if let Some(lowered) = try_preprocess_postfix_access_or_method(
    direct_method_call,
    inside_struct_match_expansion,
    &head_form,
    &args,
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    &def_name,
    &call_info,
    ctx.call_location.clone(),
    ctx.check_warnings,
    ctx.call_stack,
  )? {
    return Ok(lowered);
  }

  let head_value = match &head_form {
    Calcit::Import(CalcitImport { ns, def, .. }) => lookup_callable_ns_def_for_preprocess(ns, def, ctx.check_warnings, ctx.call_stack)?,
    Calcit::Local(local) => explicit_open::static_callee(local, ctx.scope_types),
    _ => None,
  };

  // == Tips ==
  // Macro from value: will be called during processing
  // Func from value: for checking arity
  // Tag: transforming into tag expression
  // Syntax: handled directly during preprocessing
  // Thunk: invalid here

  match head_value {
    Some(Calcit::Macro { id: macro_id, info }) => {
      if matches!(&head_form, Calcit::Import(_)) {
        note_percent_struct_literal(&info, head, &args, ctx.scope_defs, ctx.file_ns);
        note_legacy_migration_core_call(&info.def_ns, info.name.as_ref(), head.get_location(), ctx.file_ns);
      }
      preprocess_macro_call(&info, &macro_id, xs, &args, def_name.as_ref(), ctx)
    }

    Some(Calcit::Fn { info, .. }) => {
      // A local alias such as `let ((f option:unwrap)) (f opt)` resolves to the
      // helper too, but its call head is not the helper name.
      if matches!(&head_form, Calcit::Import(_)) {
        warn_on_direct_option_helper_call(&info, head, ctx.file_ns, ctx.check_warnings);
      }
      preprocess_known_function_call(info, head_form, args, &call_info, ctx)
    }

    _ => match &head_form {
      Calcit::Tag(tag) => {
        syntax_and_tag::preprocess_tag_call(tag, head, &head_form, &args, &def_name, inside_struct_match_expansion, &mut ctx)
      }

      Calcit::Syntax(name, name_ns) => {
        syntax_and_tag::preprocess_syntax_call(name, name_ns, xs, &head_form, &args, &def_name, &call_info, &mut ctx)
      }

      Calcit::Thunk(..) => Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Unexpected,
          format!("does not know how to preprocess a thunk: {head}"),
          ctx.call_stack,
          head.get_location(),
        )
        .with_code("E_PREPROCESS"),
      ),

      Calcit::Method(_, _)
      | Calcit::Proc(..)
      | Calcit::Local { .. }
      | Calcit::Import { .. }
      | Calcit::Registered { .. }
      | Calcit::List(..)
      | Calcit::RawCode(..)
      | Calcit::Symbol { .. }
      | Calcit::StructDef(..)
      | Calcit::EnumDef(..) => preprocess_general_call(xs, head_form, &args, prepared_receiver, &def_name, &call_info, &mut ctx),

      h => {
        let loc = h.get_location();
        Err(
          CalcitErr::use_msg_stack_location(
            CalcitErrKind::Unexpected,
            format!("unknown head `{h}` in {xs}"),
            ctx.call_stack,
            loc,
          )
          .with_code("E_CALL_NON_FUNCTION"),
        )
      }
    },
  }
}

fn preprocess_general_call(
  xs: &Arc<CalcitList>,
  head_form: Calcit,
  args: &CalcitList,
  prepared_receiver: Option<Calcit>,
  def_name: &Arc<str>,
  call_info: &CallTypeCheckInfo<'_>,
  ctx: &mut PreprocessContext<'_>,
) -> Result<Calcit, CalcitErr> {
  let head = &xs[0];
  // Postfix method syntax is represented as `(receiver .method ...)` at
  // this stage. The receiver is deliberately not callable; the method
  // rewrite below validates and resolves the actual call target.
  if !matches!(args.first(), Some(Calcit::Method(..))) {
    check_callable_type(&head_form, ctx.scope_types, ctx.file_ns, def_name, ctx.check_warnings);
    warn_on_dynamic_call_head(&head_form, ctx.scope_types, ctx.file_ns, ctx.check_warnings);
  }

  let (mut ys, has_spread) = arg_lowering::preprocess_call_arguments(&head_form, args, prepared_receiver, ctx)?;

  let processed_args = match post_arg_checks::validate_and_rewrite_post_args(&head_form, &mut ys, has_spread, def_name, ctx)? {
    post_arg_checks::PostArgOutcome::EarlyReturn(expr) => return Ok(expr),
    post_arg_checks::PostArgOutcome::Continue(processed_args) => processed_args,
  };

  post_arg_checks::optimize_static_struct_ops(&head_form, &processed_args, &mut ys, ctx.scope_types);
  post_arg_checks::specialize_method_head(&head_form, &processed_args, &mut ys, ctx)?;
  post_arg_checks::run_post_rewrite_call_checks(xs, args, &ys, def_name, ctx)?;

  if let Some(specialized) = proc_calls::check_and_lower_proc_call(&mut ys, def_name, ctx)? {
    return Ok(specialized);
  }

  fn_and_method_finalize::check_local_callable_call(&head_form, &processed_args, &mut ys, def_name, call_info, ctx)?;
  fn_and_method_finalize::check_computed_head_call(&ys, call_info, ctx)?;

  if let Some(eager_result) = proc_calls::try_handle_eager_proc(head, &ys, &processed_args, def_name, ctx)? {
    return Ok(eager_result);
  }

  fn_and_method_finalize::finalize_method_or_executable_call(ys, &processed_args, has_spread, call_info, ctx)
}

fn resolve_call_head(xs: &Arc<CalcitList>, head: &Calcit, ctx: &mut PreprocessContext<'_>) -> Result<(Calcit, CalcitList), CalcitErr> {
  if matches!(xs.call_kind(), CalcitCallKind::LoweredUnionPredicate) {
    // Compiler-synthesized `defunion` `match` member tests carry pre-resolved
    // predicate heads (`Calcit::Proc` or `calcit.core/{ref?,buffer?,cirru-quote?}`).
    // Keep them out of user-reference static-core rejection while still running
    // normal call/argument preprocessing below.
    return Ok((head.to_owned(), xs.drop_left()));
  }
  match preprocess_immediate_call_context(xs, ctx.scope_defs, ctx.scope_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack)? {
    Some(call) => Ok(call),
    None => Ok((
      preprocess_expr(
        head,
        ctx.scope_defs,
        ctx.scope_types,
        ctx.file_ns,
        ctx.check_warnings,
        ctx.call_stack,
      )?,
      xs.drop_left(),
    )),
  }
}

/// Unwrap `.call` / `.call-args` on a known function receiver so ordinary
/// argument and return proofs run before the wrapper erases them.
fn unwrap_direct_invoke_method(
  mut head_form: Calcit,
  mut args: CalcitList,
  ctx: &mut PreprocessContext<'_>,
) -> Result<(Calcit, CalcitList, Option<Calcit>, bool), CalcitErr> {
  let mut prepared_receiver = None;
  let mut direct_method_call = false;
  let method = match (&head_form, args.first()) {
    (Calcit::Method(name, calcit::MethodKind::Invoke(_)), Some(_)) => Some((name.clone(), true)),
    (_, Some(Calcit::Method(name, calcit::MethodKind::Invoke(_)))) => Some((name.clone(), false)),
    _ => None,
  };
  if let Some((method, prefix)) = method {
    let direct_args = match method.as_ref() {
      "call" => Some(args.drop_left()),
      "call-args" if args.len() == 2 => literal_invocation_args(&args[1], ctx.scope_defs),
      _ => None,
    };
    if let Some(direct_args) = direct_args
      && !matches!(args.first(), Some(Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
    {
      let receiver = if prefix {
        preprocess_expr(
          &args[0],
          ctx.scope_defs,
          ctx.scope_types,
          ctx.file_ns,
          ctx.check_warnings,
          ctx.call_stack,
        )?
      } else {
        head_form.clone()
      };
      if resolve_type_value(&receiver, ctx.scope_types).is_some_and(|ty| ty.resolve_to_nonoptional_fn().is_some()) {
        direct_method_call = true;
        head_form = receiver;
        args = direct_args;
      } else if prefix {
        // Ordinary nominal or host methods keep their dispatch path. Reuse
        // the receiver so macros and scope effects are processed only once.
        prepared_receiver = Some(receiver);
      }
    }
  }
  Ok((head_form, args, prepared_receiver, direct_method_call))
}

fn prepare_nominal_decl_args(head_form: &Calcit, args: CalcitList, ctx: &mut PreprocessContext<'_>) -> Result<CalcitList, CalcitErr> {
  if matches!(head_form, Calcit::Proc(CalcitProc::NativeStructNew)) {
    let decl_ctx = PreprocessContext::new(ctx.scope_defs, ctx.scope_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack);
    desugar_struct_field_types(&args, &decl_ctx)
  } else {
    if matches!(head_form, Calcit::Proc(CalcitProc::NativeEnumNew)) {
      let decl_ctx = PreprocessContext::new(ctx.scope_defs, ctx.scope_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack);
      object_safety::reject_non_object_safe_dyn_traits_in_defenum(&args, &decl_ctx)?;
    }
    Ok(args)
  }
}

fn is_unresolved_call_def_name(name: &str) -> bool {
  name.is_empty() || name == "??" || name == "fn"
}

fn derive_call_def_name(
  head: &Calcit,
  args: &CalcitList,
  direct_method_call: bool,
  call_location: Option<&NodeLocation>,
  call_stack: &CallStackList,
) -> Arc<str> {
  let mut def_name = grab_def_name(head);
  if is_unresolved_call_def_name(def_name.as_ref())
    && direct_method_call
    && let Some(location) = call_location
    && !is_placeholder_def_name(location.def.as_ref())
  {
    def_name = location.def.clone();
  } else if is_unresolved_call_def_name(def_name.as_ref())
    && let Some(receiver) = args.first()
  {
    def_name = grab_def_name(receiver);
  }
  if is_unresolved_call_def_name(def_name.as_ref())
    && let Some(location) = call_location
    && !is_placeholder_def_name(location.def.as_ref())
  {
    def_name = location.def.clone();
  }
  if is_unresolved_call_def_name(def_name.as_ref())
    && let Some(frame) = call_stack
      .as_list()
      .iter()
      .find(|frame| !matches!(frame.kind, StackKind::Macro) && !is_placeholder_def_name(frame.def.as_ref()))
  {
    def_name = frame.def.clone();
  }
  def_name
}

fn is_constructor_named(head_form: &Calcit, name: &str) -> bool {
  matches!(head_form, Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == name)
    || matches!(head_form, Calcit::Symbol { sym, .. } if sym.as_ref() == name)
}

fn check_call_head_guards(head_form: &Calcit, args: &CalcitList, ctx: &PreprocessContext<'_>) -> Result<(), CalcitErr> {
  if should_emit_project_source_lint(ctx.file_ns)
    && (is_constructor_named(head_form, "%{}?") || is_constructor_named(head_form, "&%{}?"))
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      "partial Struct constructors `%{}?` and `&%{}?` have been removed; use `%{}` and provide every field explicitly, using `Option :none` for fields declared as Option<T>",
      "E_NIL_LITERAL_FORBIDDEN",
      ctx.call_stack,
      ctx.call_location.clone(),
    ));
  }
  reject_opaque_component_handle_construction(head_form, args, ctx.call_stack, ctx.call_location.clone())?;
  reject_opaque_js_callable_construction(head_form, args, ctx.call_stack, ctx.call_location.clone())?;
  reject_opaque_native_async_capability_construction(head_form, args, ctx.call_stack, ctx.call_location.clone())?;
  reject_raw_primitive_in_strict_source(
    head_form,
    args,
    ctx.scope_types,
    ctx.file_ns,
    ctx.call_stack,
    ctx.call_location.clone(),
  )?;
  warn_on_removed_data_api_call(head_form, ctx.call_location.clone(), ctx.file_ns, ctx.check_warnings);
  Ok(())
}

/// Lower `%{} _ (:field value) ...` before macro arguments are preprocessed so
/// `_` cannot be mistaken for a normal unresolved symbol.
fn lower_anonymous_struct_constructor(head: &Calcit, args: &CalcitList, ctx: &mut PreprocessContext<'_>) -> Result<Calcit, CalcitErr> {
  note_legacy_migration_core_call(
    calcit::CORE_NS,
    "%{} _",
    head.get_location().or_else(|| ctx.call_location.clone()),
    ctx.file_ns,
  );
  let mut items = vec![Calcit::Proc(CalcitProc::NativeLooseStruct)];
  for entry in args.iter().skip(1) {
    let Calcit::List(pair) = entry else {
      return CalcitErr::err_str(
        CalcitErrKind::Type,
        format!("%{{}} _ expects (:field value) entries, but received: {entry}"),
      )
      .map_err(|error| error.with_code("E_SYNTAX"));
    };
    if pair.len() != 2 {
      return CalcitErr::err_str(
        CalcitErrKind::Arity,
        format!("%{{}} _ expects (:field value) entries, but received: {entry}"),
      )
      .map_err(|error| error.with_code("E_SYNTAX"));
    }
    items.extend(pair.iter().cloned());
  }
  preprocess_expr(
    &Calcit::from(CalcitList::from(items.as_slice())),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )
}

fn rebuild_call_list(head: Calcit, args: &CalcitList) -> FingerVec<Calcit> {
  let mut ys = CalcitList::new_inner_from(&[head]);
  for item in args.iter() {
    ys = ys.push(item.to_owned());
  }
  ys
}

// Retrieves the definition name from a symbol or local receiver.
pub(super) fn grab_def_name(x: &Calcit) -> Arc<str> {
  match x {
    Calcit::Symbol { info, .. } | Calcit::Local(CalcitLocal { info, .. }) => info.at_def.to_owned(),
    _ => String::from("??").into(),
  }
}

/// Executable call nodes are immutable after preprocessing and favor contiguous
/// traversal over persistent list updates. Quoted/list values stay untouched.
pub(super) fn into_executable_call(expr: Calcit) -> Calcit {
  match expr {
    Calcit::List(items) if matches!(items.as_ref(), CalcitList::List(_)) => {
      Calcit::from(CalcitList::executable(items.to_vec(), CalcitCallKind::Normal))
    }
    _ => expr,
  }
}

pub(super) fn classify_number_binary_call(head: &Calcit, args: &[Calcit], scope_types: &ScopeTypes) -> CalcitCallKind {
  let Calcit::Proc(proc) = head else {
    return CalcitCallKind::Normal;
  };
  let operation = match proc {
    CalcitProc::NativeAdd => CalcitNumberBinaryOp::Add,
    CalcitProc::NativeMinus => CalcitNumberBinaryOp::Subtract,
    CalcitProc::NativeMultiply => CalcitNumberBinaryOp::Multiply,
    CalcitProc::NativeDivide => CalcitNumberBinaryOp::Divide,
    CalcitProc::NativeNumberRem => CalcitNumberBinaryOp::Remainder,
    CalcitProc::NativeLessThan => CalcitNumberBinaryOp::LessThan,
    CalcitProc::NativeGreaterThan => CalcitNumberBinaryOp::GreaterThan,
    _ => return CalcitCallKind::Normal,
  };
  if args.len() != 2
    || !args
      .iter()
      .all(|arg| matches!(resolve_type_value(arg, scope_types).as_deref(), Some(CalcitTypeAnnotation::Number)))
  {
    return CalcitCallKind::Normal;
  }
  CalcitCallKind::NumberBinary(operation)
}
