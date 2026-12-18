use super::*;

pub(super) fn preprocess_tag_call(
  tag: &EdnTag,
  head: &Calcit,
  head_form: &Calcit,
  args: &CalcitList,
  def_name: &Arc<str>,
  inside_struct_match_expansion: bool,
  ctx: &mut PreprocessContext<'_>,
) -> Result<Calcit, CalcitErr> {
  if args.len() != 1 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("{head} expected 1 hashmap to call"),
        ctx.call_stack,
        head.get_location(),
      )
      .with_code("E_ARITY"),
    );
  }

  // Preprocess the argument first to get type info.
  let processed_arg = preprocess_expr(
    &args[0],
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;

  // Try to resolve the arg type as a struct value for indexed access optimization.
  if let Some(type_info) = resolve_type_value(&processed_arg, ctx.scope_types)
    && let Some(struct_def) = type_info.as_ref().resolve_to_struct()
    && let Some(idx) = struct_def.index_of(tag.ref_str())
  {
    // Emit (&struct:nth processed_arg idx :field-tag).
    // The field tag lets every backend reject stale index metadata after schema drift.
    let items: Vec<Calcit> = vec![
      Calcit::Proc(CalcitProc::NativeStructNth),
      processed_arg,
      Calcit::Number(idx as f64),
      Calcit::Tag(tag.to_owned()),
    ];
    let nth_call = Calcit::from(CalcitList::from(items.as_slice()));
    if post_lowering::enabled() {
      let Calcit::List(nth_items) = &nth_call else {
        unreachable!("nth_call is a list");
      };
      let before_head = head_form.clone();
      let before_arg = nth_items[1].clone();
      post_lowering::record_rewrite(
        post_lowering::RewriteOrigin::TagFieldAccess,
        move || Calcit::from(CalcitList::from(&[before_head, before_arg])),
        &nth_call,
        ctx.scope_types,
        ctx.call_location.clone().or_else(|| head.get_location()),
      );
    }
    return Ok(nth_call);
  }

  if let Some(type_info) = resolve_type_value(&processed_arg, ctx.scope_types) {
    if type_info.as_ref().resolve_to_struct().is_some() {
      if !inside_struct_match_expansion {
        if def_name.as_ref() != GENERATED_DEF {
          check_field_in_struct(&processed_arg, head, ctx.scope_types, ctx.file_ns, ctx.check_warnings);
        } else if let Some(location) = let_struct_destructure_location(ctx.call_stack) {
          check_field_in_struct_at(
            &processed_arg,
            head,
            ctx.scope_types,
            ctx.file_ns,
            Some(location),
            ctx.check_warnings,
          );
        }
      }
      return Ok(Calcit::from(CalcitList::from(&[
        Calcit::Proc(CalcitProc::NativeStructGet),
        processed_arg,
        head.to_owned(),
      ])));
    }
    if is_anonymous_struct_type(type_info.as_ref()) {
      warn_required_struct_field_type(
        tag.ref_str(),
        &processed_arg,
        Some(type_info.as_ref()),
        RequiredStructFieldWarningContext {
          file_ns: ctx.file_ns,
          def_name: def_name.as_ref(),
          location: head.get_location().or_else(|| source_location_in_namespace(&args[0], ctx.file_ns)),
          call_stack: ctx.call_stack,
        },
        ctx.check_warnings,
      );
      return Ok(Calcit::from(CalcitList::from(&[
        Calcit::Proc(CalcitProc::NativeStructGet),
        processed_arg,
        head.to_owned(),
      ])));
    }
  }

  // A tag in function position is the required Struct-field accessor.
  // Do not silently turn it into an Option-producing collection lookup:
  // that makes the expression's contract depend on whether inference
  // happened to recover a Struct type. Keep the fallback only to let
  // preprocessing continue and collect more diagnostics; check-only and
  // normal execution reject the warning below.
  let receiver_type = resolve_type_value(&processed_arg, ctx.scope_types);
  warn_required_struct_field_type(
    tag.ref_str(),
    &processed_arg,
    receiver_type.as_deref(),
    RequiredStructFieldWarningContext {
      file_ns: ctx.file_ns,
      def_name: def_name.as_ref(),
      location: head.get_location().or_else(|| source_location_in_namespace(&args[0], ctx.file_ns)),
      call_stack: ctx.call_stack,
    },
    ctx.check_warnings,
  );

  // Preserve the old lowering after recording the hard diagnostic so
  // later expressions can still be checked in the same pass.
  let get_method = Calcit::Import(CalcitImport {
    ns: calcit::CORE_NS.into(),
    def: "get".into(),
    info: Arc::new(ImportInfo::Core {
      at_ns: Arc::from(ctx.file_ns),
    }),
    def_id: Some(program::ensure_def_id(calcit::CORE_NS, "get").0),
  });

  let code = Calcit::from(CalcitList::from(&[get_method, args[0].to_owned(), head.to_owned()]));
  preprocess_expr(
    &code,
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn preprocess_syntax_call(
  name: &CalcitSyntax,
  name_ns: &Arc<str>,
  xs: &Arc<CalcitList>,
  head: &Calcit,
  head_form: &Calcit,
  args: &CalcitList,
  def_name: &Arc<str>,
  call_info: &CallTypeCheckInfo<'_>,
  is_legacy_hint_fn_head: bool,
  ctx: &mut PreprocessContext<'_>,
) -> Result<Calcit, CalcitErr> {
  let call_location = ctx.call_location.take();
  match name {
    CalcitSyntax::Quasiquote => preprocess_quasiquote(name, name_ns, args, ctx),
    CalcitSyntax::Defn | CalcitSyntax::Defmacro | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport => {
      ctx.call_location = call_location;
      preprocess_defn(name, name_ns, args, ctx)
    }
    CalcitSyntax::CoreLet => preprocess_core_let(name, name_ns, args, ctx),
    CalcitSyntax::If => preprocess_if(name, name_ns, args, ctx),
    CalcitSyntax::Try if args.len() == 2 => preprocess_try_syntax(head_form, args, def_name, call_info, call_location, ctx),
    CalcitSyntax::Try
    | CalcitSyntax::Macroexpand
    | CalcitSyntax::MacroexpandAll
    | CalcitSyntax::Macroexpand1
    | CalcitSyntax::Gensym => preprocess_each_items(name, name_ns, args, ctx),
    CalcitSyntax::Reset => {
      let form = preprocess_each_items(name, name_ns, args, ctx)?;
      if let Calcit::List(items) = &form {
        check_reset_arg_types(head_form, &items.drop_left(), ctx.scope_types, ctx.file_ns, ctx.check_warnings);
      }
      Ok(form)
    }
    CalcitSyntax::Quote | CalcitSyntax::Eval => preprocess_quote(name, name_ns, args, ctx.scope_defs, ctx.file_ns),
    CalcitSyntax::HintFn => preprocess_hint_fn_syntax(name, name_ns, head, args, is_legacy_hint_fn_head, call_location, ctx),
    CalcitSyntax::Defref => preprocess_defref(name, name_ns, args, ctx),
    CalcitSyntax::CallSpread => {
      // Explicit core calls must use the same proof path as surface `&` calls.
      preprocess_expr(
        &Calcit::from(args.clone()),
        ctx.scope_defs,
        ctx.scope_types,
        ctx.file_ns,
        ctx.check_warnings,
        ctx.call_stack,
      )
    }
    CalcitSyntax::AssertType => {
      preprocess_assert_type_with_obligation(name, name_ns, args, ctx, Some(source_replay::Assertion::at_source(xs)))
    }
    CalcitSyntax::UnsafeCoerce => preprocess_unsafe_coerce(name, name_ns, args, ctx),
    CalcitSyntax::JsCast | CalcitSyntax::TryJsCast => preprocess_js_cast(*name, name_ns, args, ctx),
    CalcitSyntax::TryJs => preprocess_try_js(*name, name_ns, args, ctx),
    CalcitSyntax::ParseCirruEdnAs | CalcitSyntax::TryParseCirruEdnAs => {
      ctx.call_location = call_location;
      preprocess_parse_cirru_edn_as(name, name_ns, args, ctx)
    }
    CalcitSyntax::DecodeMapAs | CalcitSyntax::TryDecodeMapAs => {
      ctx.call_location = call_location;
      preprocess_decode_map_as(name, name_ns, args, ctx)
    }
    CalcitSyntax::EncodeMapAs => preprocess_encode_map_as(name, name_ns, args, ctx),
    CalcitSyntax::AnyBox => preprocess_any_box(name, name_ns, args, ctx),
    CalcitSyntax::AnyDowncast => preprocess_any_downcast(name, name_ns, args, ctx),
    CalcitSyntax::AssertTraits => preprocess_assert_traits(name, name_ns, args, ctx),
    CalcitSyntax::DynBox => object_safety::preprocess_dyn_box(name, name_ns, args, ctx),
    CalcitSyntax::Match => preprocess_match(name, name_ns, args, ctx),
    CalcitSyntax::IncludeText | CalcitSyntax::IncludeBytes => {
      ctx.call_location = call_location;
      preprocess_include_file(name, args, ctx)
    }
    CalcitSyntax::ArgSpread => CalcitErr::err_nodes(CalcitErrKind::Syntax, "`&` cannot be preprocessed as operator", &xs.to_vec())
      .map_err(|error| error.with_code("E_SYNTAX")),
    CalcitSyntax::MacroInterpolate => {
      CalcitErr::err_nodes(CalcitErrKind::Syntax, "`~` cannot be preprocessed as operator", &xs.to_vec())
        .map_err(|error| error.with_code("E_SYNTAX"))
    }
    CalcitSyntax::MacroInterpolateSpread => {
      CalcitErr::err_nodes(CalcitErrKind::Syntax, "`~@` cannot be preprocessed as operator", &xs.to_vec())
        .map_err(|error| error.with_code("E_SYNTAX"))
    }
  }
}

fn preprocess_try_syntax(
  head_form: &Calcit,
  args: &CalcitList,
  def_name: &Arc<str>,
  call_info: &CallTypeCheckInfo<'_>,
  call_location: Option<NodeLocation>,
  ctx: &mut PreprocessContext<'_>,
) -> Result<Calcit, CalcitErr> {
  // The runtime supplies a String only on failure. Contextualize the
  // handler input, never its result or lexical permissions; retain the
  // original lazy handler expression in the executable syntax.
  let body = preprocess_argument_with_context(
    &args[0],
    None,
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  let expected = Arc::new(CalcitTypeAnnotation::from_function_parts(
    vec![Arc::new(CalcitTypeAnnotation::String)],
    calcit::DYNAMIC_TYPE.clone(),
  ));
  let handler = preprocess_argument_with_context(
    &args[1],
    Some((&expected, false, &[])),
    ctx.scope_defs,
    ctx.scope_types,
    ctx.file_ns,
    ctx.check_warnings,
    ctx.call_stack,
  )?;
  if !type_inference::expression_definitely_diverges(&handler) {
    check_callable_type(&handler, ctx.scope_types, ctx.file_ns, def_name, ctx.check_warnings);
  }
  if let Some(annotation) = resolve_type_value(&handler, ctx.scope_types)
    && let Some(signature) = annotation.resolve_to_nonoptional_fn()
  {
    let error_args = CalcitList::from(&[Calcit::Str(Arc::from(""))][..]);
    reject_strict_unproven_generic_relation(
      &handler,
      &error_args,
      &signature,
      ctx.scope_types,
      ctx.file_ns,
      ctx.call_stack,
      call_location,
    )?;
    // Reuse ordinary callable checking. This synthetic binding is
    // proof-only and never enters the source or executable tree.
    let sym: Arc<str> = Arc::from("try-handler");
    let local = CalcitLocal {
      idx: CalcitLocal::track_sym(&sym),
      sym,
      info: Arc::new(CalcitSymbolInfo {
        at_ns: Arc::from(ctx.file_ns),
        at_def: def_name.clone(),
      }),
      location: handler.get_location().map(|location| location.coord),
      type_info: annotation,
    };
    check_local_fn_call_arg_types(&handler, &local, &error_args, ctx.scope_types, call_info, ctx.check_warnings);
  }
  Ok(Calcit::from(vec![head_form.clone(), body, handler]))
}

fn preprocess_hint_fn_syntax(
  name: &CalcitSyntax,
  name_ns: &Arc<str>,
  head: &Calcit,
  args: &CalcitList,
  is_legacy_hint_fn_head: bool,
  call_location: Option<NodeLocation>,
  ctx: &mut PreprocessContext<'_>,
) -> Result<Calcit, CalcitErr> {
  if is_legacy_hint_fn_head && should_emit_project_source_lint(ctx.file_ns) {
    let advisory_location = call_location
      .clone()
      .or_else(|| head.get_location())
      .or_else(|| args.first().and_then(Calcit::get_location))
      .or_else(|| {
        ctx
          .call_stack
          .0
          .first()
          .map(|frame| NodeLocation::new(frame.ns.to_owned(), frame.def.to_owned(), Arc::new(vec![])))
      });
    if let Some(location) = advisory_location {
      push_advisory(LocatedWarning::new_with_detail(
        "`hint-fn` is deprecated and renamed to `fn-type`; write `fn-type $ Fn …` (or `fn-type Async`) instead, or run `calcit edit format` to migrate the Snapshot".to_owned(),
        location,
        Some(crate::snapshot::LEGACY_TYPE_SYNTAX_WARNING.to_owned()),
        None,
      ));
    }
  }
  preprocess_hint_fn(name, name_ns, args, ctx).map_err(|mut error| {
    if error.location.is_none() {
      error.location = call_location.clone().map(Arc::new);
    }
    error
  })
}
