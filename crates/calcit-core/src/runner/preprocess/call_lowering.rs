use super::*;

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
  let (mut head_form, mut args) = if matches!(xs.call_kind(), CalcitCallKind::LoweredUnionPredicate) {
    // Compiler-synthesized `defunion` `match` member tests carry pre-resolved
    // predicate heads (`Calcit::Proc` or `calcit.core/{ref?,buffer?,cirru-quote?}`).
    // Keep them out of user-reference static-core rejection while still running
    // normal call/argument preprocessing below.
    (head.to_owned(), xs.drop_left())
  } else {
    match preprocess_immediate_call_context(xs, scope_defs, scope_types, file_ns, check_warnings, call_stack)? {
      Some(call) => call,
      None => (
        preprocess_expr(head, scope_defs, scope_types, file_ns, check_warnings, call_stack)?,
        xs.drop_left(),
      ),
    }
  };
  // A function's built-in invocation methods call the receiver itself. Keep
  // the actual callee in head position so ordinary argument and return proofs,
  // including generic and effect checks, run before the wrapper erases them.
  let mut prepared_receiver = None;
  let mut direct_method_call = false;
  let method = match (&head_form, args.first()) {
    (Calcit::Method(name, calcit::MethodKind::Invoke(_)), Some(_)) => Some((name, true)),
    (_, Some(Calcit::Method(name, calcit::MethodKind::Invoke(_)))) => Some((name, false)),
    _ => None,
  };
  if let Some((method, prefix)) = method {
    let direct_args = match method.as_ref() {
      "call" => Some(args.drop_left()),
      "call-args" if args.len() == 2 => literal_invocation_args(&args[1], scope_defs),
      _ => None,
    };
    if let Some(direct_args) = direct_args
      && !matches!(args.first(), Some(Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
    {
      let receiver = if prefix {
        preprocess_expr(&args[0], scope_defs, scope_types, file_ns, check_warnings, call_stack)?
      } else {
        head_form.clone()
      };
      if resolve_type_value(&receiver, scope_types).is_some_and(|ty| ty.resolve_to_nonoptional_fn().is_some()) {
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
  let args = if matches!(&head_form, Calcit::Proc(CalcitProc::NativeStructNew)) {
    let ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
    desugar_struct_field_types(&args, &ctx)?
  } else {
    if matches!(&head_form, Calcit::Proc(CalcitProc::NativeEnumNew)) {
      let ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
      object_safety::reject_non_object_safe_dyn_traits_in_defenum(&args, &ctx)?;
    }
    args
  };
  let mut def_name = grab_def_name(head);
  if def_name.as_ref() == "??"
    && direct_method_call
    && let Some(location) = &call_location
  {
    def_name = location.def.clone();
  } else if def_name.as_ref() == "??"
    && let Some(receiver) = args.first()
  {
    def_name = grab_def_name(receiver);
  }
  // `struct-match` expands all nominal branches before runtime guards select
  // one. Branch locals can temporarily carry the scrutinee's type while the
  // generated code is preprocessed, so validating those generated probes here
  // would report fields from the non-selected Struct variants as source errors.
  let inside_struct_match_expansion = call_stack
    .0
    .iter()
    .any(|frame| matches!(frame.kind, StackKind::Macro) && frame.def.as_ref() == "struct-match");
  let call_info = CallTypeCheckInfo {
    file_ns,
    def_name: &def_name,
    call_location: call_location.clone(),
  };

  let is_constructor_named = |name: &str| {
    matches!(&head_form, Calcit::Import(CalcitImport { ns, def, .. }) if ns.as_ref() == calcit::CORE_NS && def.as_ref() == name)
      || matches!(&head_form, Calcit::Symbol { sym, .. } if sym.as_ref() == name)
  };

  if should_emit_project_source_lint(file_ns) && (is_constructor_named("%{}?") || is_constructor_named("&%{}?")) {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      "partial Struct constructors `%{}?` and `&%{}?` have been removed; use `%{}` and provide every field explicitly, using `Option :none` for fields declared as Option<T>",
      "E_PARTIAL_STRUCT_NIL_FILL",
      call_stack,
      call_location,
    ));
  }
  reject_opaque_component_handle_construction(&head_form, &args, call_stack, call_location.clone())?;
  reject_opaque_js_callable_construction(&head_form, &args, call_stack, call_location.clone())?;
  reject_raw_primitive_in_strict_source(&head_form, &args, scope_types, file_ns, call_stack, call_location.clone())?;
  warn_on_removed_data_api_call(&head_form, call_location.clone(), file_ns, check_warnings);

  let has_anonymous_definition_marker = matches!(args.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "_");

  // `%{} _ (:field value) ...` is the canonical anonymous-struct
  // constructor. Lower it before macro arguments are preprocessed so `_`
  // cannot be mistaken for a normal unresolved symbol.
  if has_anonymous_definition_marker && is_constructor_named("%{}") {
    note_legacy_migration_core_call(
      calcit::CORE_NS,
      "%{} _",
      head.get_location().or_else(|| call_location.clone()),
      file_ns,
    );
    let mut items = vec![Calcit::Proc(CalcitProc::NativeLooseStruct)];
    for entry in args.iter().skip(1) {
      let Calcit::List(pair) = entry else {
        return CalcitErr::err_str(
          CalcitErrKind::Type,
          format!("%{{}} _ expects (:field value) entries, but received: {entry}"),
        )
        .map_err(|error| error.with_code("E_RECORD_LITERAL_ENTRY"));
      };
      if pair.len() != 2 {
        return CalcitErr::err_str(
          CalcitErrKind::Arity,
          format!("%{{}} _ expects (:field value) entries, but received: {entry}"),
        )
        .map_err(|error| error.with_code("E_RECORD_LITERAL_ENTRY"));
      }
      items.extend(pair.iter().cloned());
    }
    return preprocess_expr(
      &Calcit::from(CalcitList::from(items.as_slice())),
      scope_defs,
      scope_types,
      file_ns,
      check_warnings,
      call_stack,
    );
  }

  if let Some(lowered) = try_preprocess_tag_access_head(
    &head_form,
    &args,
    scope_defs,
    scope_types,
    file_ns,
    &def_name,
    check_warnings,
    call_stack,
  )? {
    return Ok(lowered);
  }

  // === Postfix struct field access / method call detection ===
  // Pattern: (expr :field) where expr has a known struct type → rewrite to (.-field expr)
  // Pattern: (expr .method args...) where expr has a known struct/enum/trait type → rewrite to (.method expr args...)
  // When type is unknown (Dynamic), silently fall through — :tag / .method may be normal arguments.
  if let Some(rewritten) =
    try_rewrite_struct_enum_constructor_head_call(&head_form, &args, scope_types, file_ns, &def_name, check_warnings, call_stack)?
  {
    // The lowered constructor stands in the sugar's position.
    let _tail = tail_context::TailScope::forward();
    return preprocess_expr(&rewritten, scope_defs, scope_types, file_ns, check_warnings, call_stack);
  }

  if let Some(lowered) = try_preprocess_postfix_access_or_method(
    direct_method_call,
    inside_struct_match_expansion,
    &head_form,
    &args,
    scope_defs,
    scope_types,
    file_ns,
    &def_name,
    &call_info,
    call_location.clone(),
    check_warnings,
    call_stack,
  )? {
    return Ok(lowered);
  }

  let head_value = match &head_form {
    Calcit::Import(CalcitImport { ns, def, .. }) => lookup_callable_ns_def_for_preprocess(ns, def, check_warnings, call_stack)?,
    Calcit::Local(local) => explicit_open::static_callee(local, scope_types),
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
        note_percent_struct_literal(&info, head, &args, scope_defs, file_ns);
        note_legacy_migration_core_call(&info.def_ns, info.name.as_ref(), head.get_location(), file_ns);
      }
      preprocess_macro_call(
        &info,
        &macro_id,
        xs,
        &args,
        def_name.as_ref(),
        PreprocessContext {
          scope_defs,
          scope_types,
          file_ns,
          check_warnings,
          call_stack,
          call_location,
        },
      )
    }

    Some(Calcit::Fn { info, .. }) => {
      // A local alias such as `let ((f option:unwrap)) (f opt)` resolves to the
      // helper too, but its call head is not the helper name.
      if matches!(&head_form, Calcit::Import(_)) {
        warn_on_direct_option_helper_call(&info, head, file_ns, check_warnings);
      }
      preprocess_known_function_call(
        info,
        head_form,
        args,
        &call_info,
        PreprocessContext {
          scope_defs,
          scope_types,
          file_ns,
          check_warnings,
          call_stack,
          call_location,
        },
      )
    }

    _ => match &head_form {
      Calcit::Tag(tag) => {
        if args.len() == 1 {
          // Preprocess the argument first to get type info
          let processed_arg = preprocess_expr(&args[0], scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
          // Try to resolve the arg type as a struct value for indexed access optimization
          if let Some(type_info) = resolve_type_value(&processed_arg, scope_types)
            && let Some(struct_def) = type_info.as_ref().resolve_to_struct()
            && let Some(idx) = struct_def.index_of(tag.ref_str())
          {
            // Emit (&struct:nth processed_arg idx :field-tag)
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
                scope_types,
                call_location.or_else(|| head.get_location()),
              );
            }
            return Ok(nth_call);
          }
          if let Some(type_info) = resolve_type_value(&processed_arg, scope_types) {
            if type_info.as_ref().resolve_to_struct().is_some() {
              if !inside_struct_match_expansion {
                if def_name.as_ref() != GENERATED_DEF {
                  check_field_in_struct(&processed_arg, head, scope_types, file_ns, check_warnings);
                } else if let Some(location) = let_struct_destructure_location(call_stack) {
                  check_field_in_struct_at(&processed_arg, head, scope_types, file_ns, Some(location), check_warnings);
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
                  file_ns,
                  def_name: def_name.as_ref(),
                  location: head.get_location().or_else(|| source_location_in_namespace(&args[0], file_ns)),
                  call_stack,
                },
                check_warnings,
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
          let receiver_type = resolve_type_value(&processed_arg, scope_types);
          warn_required_struct_field_type(
            tag.ref_str(),
            &processed_arg,
            receiver_type.as_deref(),
            RequiredStructFieldWarningContext {
              file_ns,
              def_name: def_name.as_ref(),
              location: head.get_location().or_else(|| source_location_in_namespace(&args[0], file_ns)),
              call_stack,
            },
            check_warnings,
          );

          // Preserve the old lowering after recording the hard diagnostic so
          // later expressions can still be checked in the same pass.
          let get_method = Calcit::Import(CalcitImport {
            ns: calcit::CORE_NS.into(),
            def: "get".into(),
            info: Arc::new(ImportInfo::Core { at_ns: Arc::from(file_ns) }),
            def_id: Some(program::ensure_def_id(calcit::CORE_NS, "get").0),
          });

          let code = Calcit::from(CalcitList::from(&[get_method, args[0].to_owned(), head.to_owned()]));
          preprocess_expr(&code, scope_defs, scope_types, file_ns, check_warnings, call_stack)
        } else {
          Err(
            CalcitErr::use_msg_stack_location(
              CalcitErrKind::Arity,
              format!("{head} expected 1 hashmap to call"),
              call_stack,
              head.get_location(),
            )
            .with_code("E_TAG_CALL_ARITY"),
          )
        }
      }

      Calcit::Syntax(name, name_ns) => match name {
        CalcitSyntax::Quasiquote => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          Ok(preprocess_quasiquote(name, name_ns, &args, &mut ctx)?)
        }
        CalcitSyntax::Defn | CalcitSyntax::Defmacro | CalcitSyntax::DefWasmExport | CalcitSyntax::DefWasmImport => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          ctx.call_location = call_location;
          Ok(preprocess_defn(name, name_ns, &args, &mut ctx)?)
        }
        CalcitSyntax::CoreLet => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          Ok(preprocess_core_let(name, name_ns, &args, &mut ctx)?)
        }
        CalcitSyntax::If => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          Ok(preprocess_if(name, name_ns, &args, &mut ctx)?)
        }
        CalcitSyntax::Try if args.len() == 2 => {
          // The runtime supplies a String only on failure. Contextualize the
          // handler input, never its result or lexical permissions; retain the
          // original lazy handler expression in the executable syntax.
          let body = preprocess_argument_with_context(&args[0], None, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
          let expected = Arc::new(CalcitTypeAnnotation::from_function_parts(
            vec![Arc::new(CalcitTypeAnnotation::String)],
            calcit::DYNAMIC_TYPE.clone(),
          ));
          let handler = preprocess_argument_with_context(
            &args[1],
            Some((&expected, false, &[])),
            scope_defs,
            scope_types,
            file_ns,
            check_warnings,
            call_stack,
          )?;
          if !type_inference::expression_definitely_diverges(&handler) {
            check_callable_type(&handler, scope_types, file_ns, &def_name, check_warnings);
          }
          if let Some(annotation) = resolve_type_value(&handler, scope_types)
            && let Some(signature) = annotation.resolve_to_nonoptional_fn()
          {
            let error_args = CalcitList::from(&[Calcit::Str(Arc::from(""))][..]);
            reject_strict_unproven_generic_relation(
              &handler,
              &error_args,
              &signature,
              scope_types,
              file_ns,
              call_stack,
              call_location,
            )?;
            // Reuse ordinary callable checking. This synthetic binding is
            // proof-only and never enters the source or executable tree.
            let sym: Arc<str> = Arc::from("try-handler");
            let local = CalcitLocal {
              idx: CalcitLocal::track_sym(&sym),
              sym,
              info: Arc::new(CalcitSymbolInfo {
                at_ns: Arc::from(file_ns),
                at_def: def_name.clone(),
              }),
              location: handler.get_location().map(|location| location.coord),
              type_info: annotation,
            };
            check_local_fn_call_arg_types(&handler, &local, &error_args, scope_types, &call_info, check_warnings);
          }
          Ok(Calcit::from(vec![head_form, body, handler]))
        }
        CalcitSyntax::Try
        | CalcitSyntax::Macroexpand
        | CalcitSyntax::MacroexpandAll
        | CalcitSyntax::Macroexpand1
        | CalcitSyntax::Gensym => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          Ok(preprocess_each_items(name, name_ns, &args, &mut ctx)?)
        }
        CalcitSyntax::Reset => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          let form = preprocess_each_items(name, name_ns, &args, &mut ctx)?;
          if let Calcit::List(items) = &form {
            check_reset_arg_types(&head_form, &items.drop_left(), scope_types, file_ns, check_warnings);
          }
          Ok(form)
        }
        CalcitSyntax::Quote | CalcitSyntax::Eval => Ok(preprocess_quote(name, name_ns, &args, scope_defs, file_ns)?),
        CalcitSyntax::HintFn => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          preprocess_hint_fn(name, name_ns, &args, &mut ctx).map_err(|mut error| {
            if error.location.is_none() {
              error.location = call_location.clone().map(Arc::new);
            }
            error
          })
        }
        CalcitSyntax::Defref => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          Ok(preprocess_defref(name, name_ns, &args, &mut ctx)?)
        }
        CalcitSyntax::CallSpread => {
          // Explicit core calls must use the same proof path as surface `&` calls.
          preprocess_expr(
            &Calcit::from(args.clone()),
            scope_defs,
            scope_types,
            file_ns,
            check_warnings,
            call_stack,
          )
        }
        CalcitSyntax::AssertType => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          preprocess_assert_type_with_obligation(name, name_ns, &args, &mut ctx, Some(source_replay::Assertion::at_source(xs)))
        }
        CalcitSyntax::UnsafeCoerce => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          preprocess_unsafe_coerce(name, name_ns, &args, &mut ctx)
        }
        CalcitSyntax::JsCast | CalcitSyntax::TryJsCast => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          preprocess_js_cast(*name, name_ns, &args, &mut ctx)
        }
        CalcitSyntax::TryJs => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          preprocess_try_js(*name, name_ns, &args, &mut ctx)
        }
        CalcitSyntax::ParseCirruEdnAs | CalcitSyntax::TryParseCirruEdnAs => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          ctx.call_location = call_location;
          preprocess_parse_cirru_edn_as(name, name_ns, &args, &mut ctx)
        }
        CalcitSyntax::DecodeMapAs | CalcitSyntax::TryDecodeMapAs => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          ctx.call_location = call_location;
          preprocess_decode_map_as(name, name_ns, &args, &mut ctx)
        }
        CalcitSyntax::EncodeMapAs => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          preprocess_encode_map_as(name, name_ns, &args, &mut ctx)
        }
        CalcitSyntax::AnyBox => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          preprocess_any_box(name, name_ns, &args, &mut ctx)
        }
        CalcitSyntax::AnyDowncast => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          preprocess_any_downcast(name, name_ns, &args, &mut ctx)
        }
        CalcitSyntax::AssertTraits => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          preprocess_assert_traits(name, name_ns, &args, &mut ctx)
        }
        CalcitSyntax::DynBox => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          object_safety::preprocess_dyn_box(name, name_ns, &args, &mut ctx)
        }
        CalcitSyntax::Match => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          preprocess_match(name, name_ns, &args, &mut ctx)
        }
        CalcitSyntax::IncludeText | CalcitSyntax::IncludeBytes => {
          let mut ctx = PreprocessContext::new(scope_defs, scope_types, file_ns, check_warnings, call_stack);
          ctx.call_location = call_location;
          preprocess_include_file(name, &args, &ctx)
        }
        CalcitSyntax::ArgSpread => CalcitErr::err_nodes(CalcitErrKind::Syntax, "`&` cannot be preprocessed as operator", &xs.to_vec())
          .map_err(|error| error.with_code("E_SYNTAX_MARKER_AS_OPERATOR")),
        CalcitSyntax::MacroInterpolate => {
          CalcitErr::err_nodes(CalcitErrKind::Syntax, "`~` cannot be preprocessed as operator", &xs.to_vec())
            .map_err(|error| error.with_code("E_SYNTAX_MARKER_AS_OPERATOR"))
        }
        CalcitSyntax::MacroInterpolateSpread => {
          CalcitErr::err_nodes(CalcitErrKind::Syntax, "`~@` cannot be preprocessed as operator", &xs.to_vec())
            .map_err(|error| error.with_code("E_SYNTAX_MARKER_AS_OPERATOR"))
        }
      },
      Calcit::Thunk(..) => Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Unexpected,
          format!("does not know how to preprocess a thunk: {head}"),
          call_stack,
          head.get_location(),
        )
        .with_code("E_UNEXPECTED_PREPROCESS_DATA"),
      ),

      // with-type-slot must be intercepted before the generic Proc arm so that its body
      // args are preprocessed while the scoped type override is active.
      Calcit::Proc(CalcitProc::WithTypeSlot) => {
        preprocess_with_type_slot_block(&head_form, &args, scope_defs, scope_types, file_ns, check_warnings, call_stack)
      }

      Calcit::Method(_, _)
      | Calcit::Proc(..)
      | Calcit::Local { .. }
      | Calcit::Import { .. }
      | Calcit::Registered { .. }
      | Calcit::List(..)
      | Calcit::RawCode(..)
      | Calcit::Symbol { .. }
      | Calcit::StructDef(..)
      | Calcit::EnumDef(..) => {
        // Postfix method syntax is represented as `(receiver .method ...)` at
        // this stage. The receiver is deliberately not callable; the method
        // rewrite below validates and resolves the actual call target.
        if !matches!(args.first(), Some(Calcit::Method(..))) {
          check_callable_type(&head_form, scope_types, file_ns, &def_name, check_warnings);
          warn_on_dynamic_call_head(&head_form, scope_types, file_ns, check_warnings);
        }

        let mut ys = CalcitList::new_inner_from(std::slice::from_ref(&head_form));
        let mut has_spread = false;

        // The type this call's own position expects names the Struct whose
        // fields a `{}` / struct literal fills, map entries under `Map K V`,
        // and payloads of generic enum constructors like `Some` / `Result` (D4, #2733, #3152).
        let offered = tail_context::peek_for_current().map(|expected| expected.annotation);
        let struct_hint = offered
          .as_ref()
          .filter(|_| matches!(&head_form, Calcit::Proc(CalcitProc::NativeMap | CalcitProc::NativeStruct)))
          .and_then(|annotation| resolve_offered_struct_hint(Some(annotation)));
        let map_hint = if struct_hint.is_none() && matches!(&head_form, Calcit::Proc(CalcitProc::NativeMap)) {
          resolve_offered_map_hint(offered.as_ref())
        } else {
          None
        };

        if matches!(&head_form, Calcit::Proc(CalcitProc::NativeMap))
          && let Some((ref struct_def, ref annotation)) = struct_hint
        {
          // Struct-aware hashmap preprocessing: iterate key-value pairs
          let items: Vec<&Calcit> = args.iter().collect();
          for (i, item) in items.iter().enumerate() {
            if let Calcit::Syntax(CalcitSyntax::ArgSpread, _) = item {
              has_spread = true;
              ys = ys.push((*item).to_owned());
              continue;
            }

            let expected = if !has_spread
              && i % 2 == 1
              && let Some(Calcit::Tag(key_tag)) = items.get(i - 1)
              && let Some(field_idx) = struct_def.fields.iter().position(|f| f == key_tag)
            {
              resolve_struct_field_type_by_index(annotation, field_idx).map(|field_ty| match field_ty.as_ref() {
                CalcitTypeAnnotation::Nullable(inner, NullableOrigin::JsHost) => inner.clone(),
                _ => field_ty,
              })
            } else {
              None
            };
            let form = preprocess_argument_with_context(
              item,
              expected.as_ref().map(|annotation| (annotation, false, &[][..])),
              scope_defs,
              scope_types,
              file_ns,
              check_warnings,
              call_stack,
            )?;

            ys = ys.push(form);
          }
        } else if matches!(&head_form, Calcit::Proc(CalcitProc::NativeMap))
          && let Some((ref key_type, ref val_type)) = map_hint
        {
          // Map-aware literal preprocessing under `(Map K V)` (supplying contextual types to entries).
          let items: Vec<&Calcit> = args.iter().collect();
          for (i, item) in items.iter().enumerate() {
            if let Calcit::Syntax(CalcitSyntax::ArgSpread, _) = item {
              has_spread = true;
              ys = ys.push((*item).to_owned());
              continue;
            }
            let expected = if !has_spread {
              let slot = if i % 2 == 0 { key_type } else { val_type };
              (!matches!(slot.as_ref(), CalcitTypeAnnotation::Dynamic)).then(|| slot.clone())
            } else {
              None
            };
            HostSinkFrame::set_current_arg_host_nullish(expected.as_ref().is_some_and(is_js_nullish_param));
            let form = preprocess_argument_with_context(
              item,
              expected.as_ref().map(|annotation| (annotation, false, &[][..])),
              scope_defs,
              scope_types,
              file_ns,
              check_warnings,
              call_stack,
            );
            HostSinkFrame::set_current_arg_host_nullish(false);
            ys = ys.push(form?);
          }
        } else {
          let callable_contract = resolve_type_value(&head_form, scope_types).and_then(|annotation| annotation.resolve_to_fn());
          let mut callable_bindings = HashMap::new();
          // A later ordinary argument can be the only evidence for a type
          // variable returned by an earlier callback (for example
          // `Fn() -> T, T`). Gather that evidence before constructing callback
          // context so the callback body cannot choose T by source order.
          if let Some(signature) = callable_contract.as_ref()
            && !signature.generics.is_empty()
            && !pregathered_call_generics(&signature.generics, &signature.arg_types, signature.rest_type.as_ref()).is_empty()
            && !args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
          {
            let output_only = pregathered_call_generics(&signature.generics, &signature.arg_types, signature.rest_type.as_ref());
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
          }
          let complete_struct_literal = matches!(&head_form, Calcit::Proc(CalcitProc::NativeStruct))
            && args.len() % 2 == 1
            && !args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)));
          let (callable_arg_order, callable_reordered) = if !matches!(&head_form, Calcit::Proc(_) | Calcit::Method(..))
            && let Some(signature) = callable_contract.as_ref()
          {
            compute_generic_arg_preprocess_order(
              &args,
              &signature.generics,
              &signature.arg_types,
              signature.rest_type.as_ref(),
              &callable_bindings,
              contextual_generic_typing_enabled(),
              scope_defs,
              scope_types,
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
            if !has_spread
              && matches!(&head_form, Calcit::Proc(CalcitProc::NativeImplNew))
              && ys.len() >= 2
              && let Calcit::List(pair_items) = a
              && pair_items.len() == 3
              && let Some(Calcit::Tag(method_tag)) = pair_items.get(1)
              && let Some(expected_fn) = DEFIMPL_METHOD_CONTEXT.with(|cell| {
                cell
                  .borrow()
                  .as_ref()
                  .and_then(|ctx| ctx.methods.get(method_tag.ref_str()).cloned())
              })
            {
              let _nested_defimpl = DefimplContextScope::enter(None);
              let p0 = preprocess_expr(&pair_items[0], scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
              let p1 = preprocess_expr(&pair_items[1], scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
              // A body `hint-fn` in this method value names the implementing
              // type as `Self`, so it is an implicit generic of that hint.
              let method_value = if matches!(
                &pair_items[2],
                Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if scope_defs.contains(sym))
              ) {
                pair_items[2].clone()
              } else {
                crate::builtins::meta::with_implicit_self_generic_in_method_hint(&pair_items[2])
              };
              let p2 = if let Some(signature) = expected_fn.resolve_to_fn() {
                let mut context = callback_parameter_context(signature, false, &[]);
                context.check_return = true;
                let _tail = offer_callback(Some(context));
                preprocess_expr(&method_value, scope_defs, scope_types, file_ns, check_warnings, call_stack)?
              } else {
                preprocess_argument_with_context(
                  &method_value,
                  Some((&expected_fn, false, &[])),
                  scope_defs,
                  scope_types,
                  file_ns,
                  check_warnings,
                  call_stack,
                )?
              };
              ys = ys.push(Calcit::from(vec![p0, p1, p2]));
              continue;
            }
            // A retired method reports its migration before the callback is
            // checked against a contract that no longer exists.
            if ys.len() == 2
              && let Calcit::Method(name, calcit::MethodKind::Invoke(_)) = &head_form
              && let Some(receiver_type) = ys.get(1).and_then(|receiver| resolve_type_value(receiver, scope_types))
            {
              reject_retired_method_call(receiver_type.as_ref(), name, call_stack, call_location.clone())?;
            }
            // Prefix methods share the receiver-specialized callback contract
            // used by postfix methods. Process the receiver before deriving it.
            let mut member_inputs = false;
            let mut method_generics = None;
            // The callee's result in terms of the variables its parameters use.
            let mut result_pattern = None;
            let struct_field = if !has_spread
              && matches!(&head_form, Calcit::Proc(CalcitProc::NativeStruct))
              && ys.len() >= 3
              && ys.len() % 2 == 1
              && let Some(prototype) = ys.get(1)
              && let Some(field) = ys.get(ys.len() - 1).and_then(struct_constructor_field_name)
            {
              resolve_struct_value(prototype, scope_types).and_then(|value| {
                let index = value.struct_ref.fields.iter().position(|candidate| candidate.ref_str() == field)?;
                let expected = struct_hint
                  .as_ref()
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
                  CalcitTypeAnnotation::Nullable(inner, NullableOrigin::JsHost) => inner.clone(),
                  _ => expected,
                };
                Some((expected, value.struct_ref.name.clone(), field))
              })
            } else {
              None
            };
            let expected_type = if let Some((annotation, _, _)) = &struct_field {
              Some(annotation.clone())
            } else if !has_spread
              && matches!(&head_form, Calcit::Proc(CalcitProc::NativeNamedEnumNew))
              && ys.len() >= 3
              && let (Some(enum_arg), Some(Calcit::Tag(tag))) = (ys.get(1), ys.get(2))
            {
              // A variant payload declares its type like a Struct field or a
              // function input, so an inline lambda there gets it too (#2644).
              // Generic enum constructors (Some / Result / custom enums) also
              // instantiate their payload from the offered expected enum type (#3152).
              type_inference::resolve_enum_value(enum_arg, scope_types)
                .and_then(|enum_def| contextual_enum_payload_type(offered.as_ref(), &enum_def, tag.ref_str(), ys.len() - 3))
            } else if !has_spread
              && let Calcit::Method(name, calcit::MethodKind::Invoke(_)) = &head_form
              && let Some(receiver) = ys.get(1)
              && let Some(receiver_type) = resolve_type_value(receiver, scope_types)
            {
              let mut contextual_args = ys.iter().skip(1).cloned().collect::<Vec<_>>();
              // The method argument cannot establish its own enum type from a bare tag.
              if !matches!(a, Calcit::Tag(_)) {
                contextual_args.push(resolve_callback_constructor(
                  a,
                  scope_defs,
                  scope_types,
                  file_ns,
                  check_warnings,
                  call_stack,
                )?);
              }
              expected_method_argument_types(
                receiver_type.as_ref(),
                name,
                &CalcitList::from(contextual_args.as_slice()),
                scope_types,
              )
              .and_then(|context| {
                member_inputs = context.receiver_specialized;
                method_generics = Some(context.callee_owned_generics);
                result_pattern = Some(context.return_type);
                context.argument_types.get(ys.len() - 2).cloned()
              })
            } else if !has_spread
              && ys.len() == 2
              && let Calcit::Proc(proc @ (CalcitProc::Sort | CalcitProc::NativeListSort)) = &head_form
              && let Some(receiver) = ys.get(1)
              && let Some(signature) = proc.get_type_signature()
            {
              // Use the same list member contract as the later proc argument check.
              let candidate_args = CalcitList::from(&[receiver.to_owned(), a.to_owned()]);
              type_checking::specialize_proc_callback_expected_types(*proc, &candidate_args, scope_types, &signature.arg_types)
                .and_then(|types| {
                  member_inputs = true;
                  types.get(1).cloned()
                })
            } else if !has_spread
              && let Calcit::Proc(
                proc @ (CalcitProc::Foldl
                | CalcitProc::NativeMapFoldKv
                | CalcitProc::NativeListFoldl
                | CalcitProc::NativeListFoldlShortcut),
              ) = &head_form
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
              candidate_args.push(a.to_owned());
              let candidate_args = CalcitList::from(candidate_args.as_slice());
              type_checking::specialize_proc_callback_expected_types(*proc, &candidate_args, scope_types, &signature.arg_types)
                .and_then(|types| {
                  member_inputs = true;
                  types.last().cloned()
                })
            } else if !has_spread && matches!(&head_form, Calcit::Proc(CalcitProc::Recur)) {
              // A tail transfer supplies the parameters of its lexical
              // function, so each operand is written in a typed position.
              scope_types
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
              callable_contract.as_ref().and_then(|signature| {
                member_inputs = !callable_bindings.is_empty();
                result_pattern = Some(signature.return_type.substitute_type_vars(&callable_bindings));
                expected_param_type_at(&signature.arg_types, signature.rest_type.as_ref(), arg_idx)
                  .map(|expected| expected.substitute_type_vars(&callable_bindings))
              })
            } else {
              None
            };
            let has_callback_contract = callable_contract.is_some()
              || matches!(&head_form, Calcit::Method(_, calcit::MethodKind::Invoke(_)))
              || matches!(
                &head_form,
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
            let warnings_before = check_warnings.borrow().len();
            let direct_tag_position = match &head_form {
              Calcit::Proc(CalcitProc::NativeStruct) if complete_struct_literal && matches!(a, Calcit::Tag(_)) => struct_field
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
              let callee_generics = method_generics
                .as_deref()
                .or_else(|| callable_contract.as_ref().map(|signature| signature.generics.as_slice()))
                .unwrap_or(&[]);
              // A callback whose result the call's expected type already
              // names sees that result in its return position (#2733).
              let offered_bindings = result_pattern
                .as_ref()
                .and_then(|pattern| contextual_offered_result_bindings(offered_call_result().as_ref(), pattern));
              let offered_slot =
                offered_value_slot(offered_bindings.as_ref(), expected_type.as_ref()).filter(|_| !matches!(a, Calcit::Tag(_)));
              let offered_fn_inputs = offered_callback_inputs(offered_bindings.as_ref(), expected_type.as_ref());
              preprocess_argument_with_offered_return(
                a,
                offered_slot
                  .as_ref()
                  .or(offered_fn_inputs.as_ref())
                  .or(expected_type.as_ref())
                  .map(|annotation| (annotation, member_inputs, callee_generics)),
                offered_callback_return(offered_bindings.as_ref(), expected_type.as_ref()),
                direct_tag_position.map(|position| (position, call_location.clone())),
                scope_defs,
                scope_types,
                file_ns,
                check_warnings,
                call_stack,
              )
            } else {
              preprocess_expr(a, scope_defs, scope_types, file_ns, check_warnings, call_stack)
            };
            HostSinkFrame::set_current_arg_host_nullish(false);
            let form = result?;
            // An empty seed such as `(#{})` gives the accumulator no element
            // type. When the callback widens it, check the callback again with
            // the widened accumulator so the fold proves that type (#2646).
            let is_fold = match &head_form {
              Calcit::Proc(CalcitProc::Foldl | CalcitProc::NativeListFoldl | CalcitProc::NativeMapFoldKv) => true,
              Calcit::Method(name, calcit::MethodKind::Invoke(_)) => matches!(name.as_ref(), "foldl" | "fold"),
              _ => false,
            };
            let form = match widened_fold_accumulator(is_fold, &ys, expected_type.as_ref(), &form, scope_types) {
              Some(widened) => {
                check_warnings.borrow_mut().truncate(warnings_before);
                preprocess_argument_with_context(
                  a,
                  Some((&widened, member_inputs, &[])),
                  scope_defs,
                  scope_types,
                  file_ns,
                  check_warnings,
                  call_stack,
                )?
              }
              None => form,
            };
            // Specialize callback context using proven preceding inputs.
            // Nested Dynamic preserves known container shape, not concrete members.
            if !has_spread
              && let Some(signature) = callable_contract.as_ref()
              && let Some(expected) = expected_param_type_at(&signature.arg_types, signature.rest_type.as_ref(), arg_idx)
              && !empty_container_has_no_type_evidence(&form, expected.as_ref())
              && let Some(actual) = resolve_type_value(&form, scope_types)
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
              && matches!(&head_form, Calcit::Method(_, calcit::MethodKind::Invoke(_)))
              && let Some(receiver_type) = ys.get(1).and_then(|receiver| resolve_type_value(receiver, scope_types))
              && trait_list_for_receiver(receiver_type.as_ref(), scope_types)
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
        }

        // Check for struct field access after processing arguments
        let mut processed_args = CalcitList::from(ys.drop_left()); // Skip the head, convert to CalcitList
        // Struct literal construction (`%{}`, or a direct constructor call that
        // lowers to it) wraps plain payloads of Option fields (#2652).
        if matches!(head_form, Calcit::Proc(CalcitProc::NativeStruct))
          && let Some(lifted) = lift_struct_literal_options(&processed_args, scope_types, file_ns)
        {
          processed_args = lifted;
          ys = rebuild_call_list(head_form.clone(), &processed_args);
        }
        let nil_policy = if is_nil_bridge_head(&head_form) {
          NilBranchPolicy::AllowNilJoinOnly
        } else {
          NilBranchPolicy::RejectAll
        };
        for arg in processed_args.iter() {
          check_value_position_nil_branch(arg, "call argument", nil_policy, scope_types, file_ns, call_stack, None)?;
        }
        if has_spread {
          reject_known_non_list_spreads(&processed_args, scope_types, call_stack, call_location.clone())?;
        }
        reject_pending_async_arguments(&head_form, &processed_args, scope_types, call_stack)?;
        // Enforce specialized callable contracts before warning-emitting checks, matching postfix call order (#2637).
        if let Calcit::Method(method_name, calcit::MethodKind::Invoke(_)) = &head_form
          && let Some(receiver) = processed_args.first()
          && let Some(type_value) = resolve_type_value(receiver, scope_types)
          && let Some(context) = expected_method_argument_types(type_value.as_ref(), method_name, &processed_args, scope_types)
          && context.receiver_specialized
          && context
            .argument_types
            .iter()
            .any(|annotation| annotation.resolve_to_nonoptional_fn().is_some())
          && let Ok(method_args) = processed_args.skip(1)
        {
          reject_strict_unproven_specialized_contract(
            &head_form,
            &method_args,
            &context.argument_types,
            context.receiver_specialized,
            scope_types,
            file_ns,
            call_stack,
          )?;
        }
        validate_method_call(&head_form, &processed_args, scope_types, file_ns, call_stack)?;
        check_struct_field_access(&head_form, &processed_args, scope_types, file_ns, call_stack, check_warnings);
        check_struct_construction_fields(
          &head_form,
          &processed_args,
          scope_types,
          (file_ns, &def_name),
          preferred_source_call_location(call_location.clone(), call_stack),
          call_stack,
          check_warnings,
        )?;
        check_struct_update_fields(&head_form, &processed_args, scope_types, file_ns, &def_name, check_warnings);
        reject_unproven_struct_update(&head_form, &processed_args, scope_types, file_ns, call_stack)?;
        check_struct_method_args(
          &head_form,
          &processed_args,
          scope_types,
          file_ns,
          &def_name,
          preferred_source_call_location(call_location.clone(), call_stack),
          check_warnings,
        );
        check_typed_js_field_operation(
          &head_form,
          &processed_args,
          scope_types,
          file_ns,
          &def_name,
          check_warnings,
          call_stack,
        )?;
        if let Some(rewritten) = rewrite_typed_js_field_operation(&head_form, &processed_args, scope_types) {
          let rewritten_head = match &rewritten {
            Calcit::List(items) => items.first().expect("typed JS field rewrite must have a head"),
            _ => &rewritten,
          };
          require_js_ffi_feature_for_operation(rewritten_head, file_ns, &def_name, check_warnings, call_stack)?;
          return Ok(rewritten);
        }

        // Optimize &struct:get to &struct:nth when field index can be resolved at compile time
        if matches!(&head_form, Calcit::Proc(CalcitProc::NativeStructGet))
          && processed_args.len() == 2
          && let (Some(struct_arg), Some(Calcit::Tag(field_tag))) = (processed_args.first(), processed_args.get(1))
          && let Some(type_info) = resolve_type_value(struct_arg, scope_types)
          && let Some(struct_def) = type_info.as_ref().resolve_to_struct()
          && let Some(idx) = struct_def.index_of(field_tag.ref_str())
        {
          ys = CalcitList::new_inner_from(&[
            Calcit::Proc(CalcitProc::NativeStructNth),
            struct_arg.to_owned(),
            Calcit::Number(idx as f64),
            Calcit::Tag(field_tag.to_owned()),
          ]);
        }

        // Optimize &struct:assoc to &struct:assoc-at when field index can be resolved at compile time
        if let Some(indexed_call) = lower_static_struct_assoc(&head_form, &processed_args, scope_types) {
          ys = CalcitList::new_inner_from(&indexed_call);
        }

        // Optimize &struct:with to &struct:with-at when all field indices can be resolved at compile time
        if matches!(&head_form, Calcit::Proc(CalcitProc::NativeStructWith))
          && processed_args.len() >= 3
          && (processed_args.len() - 1) % 2 == 0
          && let Some(struct_arg) = processed_args.first()
          && let Some(type_info) = resolve_type_value(struct_arg, scope_types)
          && let Some(struct_def) = type_info.as_ref().resolve_to_struct()
        {
          let pair_count = (processed_args.len() - 1) / 2;
          let mut all_resolved = true;
          let mut new_args: Vec<Calcit> = Vec::with_capacity(1 + pair_count * 3);
          new_args.push(struct_arg.to_owned());

          for i in 0..pair_count {
            let k_idx = 1 + i * 2;
            let v_idx = k_idx + 1;
            if let Some(field_tag) = processed_args.get(k_idx).and_then(static_struct_field_tag) {
              if let Some(idx) = struct_def.index_of(field_tag.ref_str()) {
                new_args.push(Calcit::Number(idx as f64));
                new_args.push(Calcit::Tag(field_tag.to_owned()));
                if let Some(val) = processed_args.get(v_idx) {
                  new_args.push(val.to_owned());
                } else {
                  all_resolved = false;
                  break;
                }
              } else {
                all_resolved = false;
                break;
              }
            } else {
              all_resolved = false;
              break;
            }
          }

          if all_resolved {
            let mut items: Vec<Calcit> = Vec::with_capacity(1 + new_args.len());
            items.push(Calcit::Proc(CalcitProc::NativeStructWithAt));
            items.extend(new_args);
            ys = CalcitList::new_inner_from(&items);
          }
        }

        // Record the field-index lowering of `&struct:get` / `assoc` / `with` (#1553).
        if post_lowering::enabled()
          && !matches!(
            head_form,
            Calcit::Proc(CalcitProc::NativeStructNth | CalcitProc::NativeStructAssocAt | CalcitProc::NativeStructWithAt)
          )
          && matches!(
            ys.first(),
            Some(Calcit::Proc(
              CalcitProc::NativeStructNth | CalcitProc::NativeStructAssocAt | CalcitProc::NativeStructWithAt
            ))
          )
        {
          post_lowering::record_rewrite(
            post_lowering::RewriteOrigin::StructFieldIndex,
            || {
              let mut call = vec![head_form.clone()];
              call.extend(processed_args.iter().cloned());
              Calcit::from(call)
            },
            &Calcit::from(CalcitList::List(ys.clone())),
            scope_types,
            None,
          );
        }

        if let Calcit::Method(method_name, _) = &head_form
          && let Some(receiver) = processed_args.first()
        {
          union_types::reject_union_method_receiver(method_name, receiver, scope_types, call_stack)?;
        }
        // Infer type for Method(Invoke) and update the head if type info is available
        if let Calcit::Method(method_name, calcit::MethodKind::Invoke(_)) = &head_form
          && let Some(receiver) = processed_args.first()
          && let Some(type_value) = resolve_type_value(receiver, scope_types)
        {
          // Reconstruct the list with updated Method node carrying inferred type
          let is_external = trait_list_for_receiver(type_value.as_ref(), scope_types)
            .is_some_and(|traits| traits.iter().any(|trait_def| trait_is_external_object(trait_def.as_ref())));
          let method_kind = if is_external {
            calcit::MethodKind::ExternalInvoke(type_value)
          } else {
            calcit::MethodKind::Invoke(type_value)
          };
          let typed_method = Calcit::Method(method_name.clone(), method_kind);
          ys = rebuild_call_list(typed_method, &processed_args);
        }

        // A raw field read on a statically asserted external-object receiver
        // carries the same trait evidence as `.:field`. Preserve that evidence
        // so JS codegen applies the trait's `:names` mapping instead of reading
        // the Calcit spelling as a literal JavaScript property.
        if let Calcit::Method(field_name, calcit::MethodKind::Access) = &head_form
          && processed_args.len() == 1
          && let Some(receiver) = processed_args.first()
          && let Some(type_value) = resolve_type_value(receiver, scope_types)
          && is_external_trait_field(type_value.as_ref(), field_name.as_ref())
        {
          ys = rebuild_call_list(
            Calcit::Method(field_name.clone(), calcit::MethodKind::ExternalAccess(type_value)),
            &processed_args,
          );
        }

        if let Some(call_head) = ys.first() {
          // Recompute processed_args from ys after optimization rewrites (e.g. struct:get→nth, assoc→assoc-at)
          let processed_args = CalcitList::from(ys.drop_left());
          require_js_ffi_feature_for_operation(call_head, file_ns, def_name.as_ref(), check_warnings, call_stack)?;
          // JS local assignment must preserve the binding contract. Otherwise
          // later uses can borrow obsolete literal or predicate evidence.
          if is_local_assignment(call_head)
            && let (Some(Calcit::Local(local)), Some(value)) = (processed_args.first(), processed_args.get(1))
          {
            let expected = explicit_open::binding_contract(local)
              .or_else(|| scope_types.binding_type(&local.sym).cloned())
              .unwrap_or_else(|| local.type_info.clone());
            let actual = resolve_type_value(value, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
            if !scope_types
              .call_type_proof(&[], std::slice::from_ref(&expected), std::slice::from_ref(&actual))
              .prove(&actual, &expected)
              .is_proven()
            {
              return Err(CalcitErr::use_msg_stack_location_with_code(
                CalcitErrKind::Type,
                format!(
                  "set! value cannot prove the local `{}` contract: expected `{}`, got `{}`; declare the binding's intended type at initialization",
                  local.sym,
                  expected.to_brief_string(),
                  actual.to_brief_string()
                ),
                "E_CALL_ARGUMENT_UNPROVEN",
                call_stack,
                value.get_location().or_else(|| call_location.clone()),
              ));
            }
            // A successful write invalidates read refinements of this local.
            let is_nominal_type = |ty: &CalcitTypeAnnotation| {
              matches!(
                ty,
                CalcitTypeAnnotation::Struct(_, _)
                  | CalcitTypeAnnotation::StructDef(_)
                  | CalcitTypeAnnotation::Enum(_, _)
                  | CalcitTypeAnnotation::EnumDef(_)
                  | CalcitTypeAnnotation::TypeRef(_, _)
              )
            };
            let may_carry_nominal_impls = is_nominal_type(expected.as_ref()) || is_nominal_type(actual.as_ref());
            let impls_differ = match (
              type_inference::annotation_impls(expected.as_ref()),
              type_inference::annotation_impls(actual.as_ref()),
            ) {
              (Some(expected_impls), Some(actual_impls)) => !type_inference::impl_tables_match(&expected_impls, &actual_impls),
              (Some(_), None) | (None, Some(_)) => true,
              (None, None) => false,
            };
            let keeps_incomplete_impls = scope_types.has_incomplete_impls(&local.sym)
              || (may_carry_nominal_impls
                && (impls_differ || !type_inference::expr_has_complete_impls(value, actual.as_ref(), scope_types)));
            scope_types.insert(local.sym.clone(), expected);
            if keeps_incomplete_impls {
              scope_types.mark_incomplete_impls(local.sym.clone());
            }
            if explicit_open::invalidate_static_callee(local) {
              return Err(CalcitErr::use_msg_stack_location_with_code(
                CalcitErrKind::Type,
                format!(
                  "set! reassigns callable `{}` after its implementation supplied callback context; keep this alias immutable or provide a complete callable contract independent of its initializer",
                  local.sym,
                ),
                "E_CALL_ARGUMENT_UNPROVEN",
                call_stack,
                value.get_location().or_else(|| call_location.clone()),
              ));
            }
          }
          reject_or_warn_on_nullable_js_ffi_dereference(
            call_head,
            &processed_args,
            scope_types,
            file_ns,
            def_name.as_ref(),
            check_warnings,
            call_stack,
          )?;
          reject_or_warn_on_untyped_js_ffi_field_access(
            call_head,
            &processed_args,
            scope_types,
            file_ns,
            def_name.as_ref(),
            check_warnings,
            call_stack,
          )?;
          reject_strict_bare_enum_constructor_comparison(
            call_head,
            &processed_args,
            scope_types,
            file_ns,
            def_name.as_ref(),
            call_stack,
          )?;
          reject_strict_nominal_enum_stringification(call_head, &processed_args, scope_types, file_ns, def_name.as_ref(), call_stack)?;
          union_types::reject_union_value_use(call_head, &processed_args, scope_types, call_stack)?;
          union_types::check_union_declaration(call_head, &processed_args, file_ns, call_stack)?;
          warn_on_nominal_enum_legacy_absence_use_at(
            call_head,
            &processed_args,
            scope_types,
            file_ns,
            def_name.as_ref(),
            preferred_source_call_location(call_location.clone(), call_stack),
            check_warnings,
          );
          warn_on_option_erased_to_nil(call_head, &processed_args, scope_types, file_ns, call_stack);
          if let Calcit::Proc(proc) = call_head {
            note_legacy_proc_migration(
              proc,
              xs,
              head,
              &args,
              &processed_args,
              ProcCallSite {
                call_location: call_location.clone(),
                call_stack,
                scope_types,
                file_ns,
              },
            );
          }
          reject_or_warn_on_js_nullish_predicate_mismatch(
            call_head,
            &processed_args,
            scope_types,
            file_ns,
            def_name.as_ref(),
            check_warnings,
            call_stack,
          )?;
          reject_or_warn_on_dynamic_trait_call(
            call_head,
            &processed_args,
            scope_types,
            file_ns,
            def_name.as_ref(),
            check_warnings,
            call_stack,
          )?;
          validate_explicit_trait_call(call_head, &processed_args, scope_types, file_ns, call_stack)?;
          warn_on_method_name_conflict(call_head, &processed_args, scope_types, file_ns, def_name.as_ref(), check_warnings);
        }

        // Check Proc argument types if available
        if let Some(Calcit::Proc(proc)) = ys.first() {
          let processed_args = CalcitList::from(ys.drop_left());
          if matches!(proc, CalcitProc::Todo) {
            if processed_args.len() > 1 {
              return Err(
                CalcitErr::use_msg_stack_location(
                  CalcitErrKind::Arity,
                  format!("todo! expects 0~1 arguments, got {}", processed_args.len()),
                  call_stack,
                  call_location,
                )
                .with_code("E_TODO_ARGS"),
              );
            }
            if let Some(message) = processed_args.first()
              && !matches!(message, Calcit::Str(_))
            {
              let argument_location = message.get_location().or_else(|| call_location.clone());
              return Err(
                CalcitErr::use_msg_stack_location(
                  CalcitErrKind::Type,
                  "todo! expects an optional static String message",
                  call_stack,
                  argument_location,
                )
                .with_code("E_TODO_ARGS"),
              );
            }
            let enclosing_def = call_location
              .as_ref()
              .map(|location| location.def.as_ref())
              .or_else(|| call_stack.0.first().map(|frame| frame.def.as_ref()))
              .unwrap_or_else(|| def_name.as_ref());
            let message = match processed_args.first() {
              None => ": implementation is pending".to_owned(),
              Some(Calcit::Str(message)) => format!(": {message}"),
              Some(_) => unreachable!("invalid todo! message was rejected above"),
            };
            gen_check_warning_code_at(
              format!("[Error] TODO placeholder in {file_ns}/{enclosing_def}{message}"),
              "E_TODO",
              file_ns,
              call_location.clone(),
              check_warnings,
            );
          }
          if matches!(proc, CalcitProc::Unreachable) {
            return lower_unreachable_call(
              &processed_args,
              scope_types,
              file_ns,
              def_name.as_ref(),
              call_stack,
              call_location,
              check_warnings,
            );
          }
          // A proc head carries no definition name; name the enclosing
          // definition the way the warning location already does (#2608).
          let proc_call_location = preferred_source_call_location(call_location.clone(), call_stack);
          let proc_call_def = match &proc_call_location {
            Some(location) if def_name.as_ref() == "??" => location.def.clone(),
            _ => def_name.clone(),
          };
          check_proc_arg_types(
            proc,
            &processed_args,
            scope_types,
            file_ns,
            &proc_call_def,
            proc_call_location,
            check_warnings,
          );
          let requires_error = match proc {
            CalcitProc::NativeTraitNew => {
              // `deftrait` expands inside `def`, so prefer the active compiling
              // definition, then the resolved proc call location or stack leaf.
              let compiling_def = builtins::meta::current_compiling_key(file_ns)
                .strip_prefix(&format!("{file_ns}/"))
                .filter(|name| *name != "??" && *name != GENERATED_DEF)
                .map(str::to_owned);
              let trait_def_name = compiling_def
                .or_else(|| {
                  (proc_call_def.as_ref() != "??" && proc_call_def.as_ref() != GENERATED_DEF).then(|| proc_call_def.to_string())
                })
                .or_else(|| {
                  call_stack
                    .0
                    .iter()
                    .find(|frame| frame.ns.as_ref() == file_ns && !matches!(frame.kind, StackKind::Macro))
                    .map(|frame| frame.def.to_string())
                })
                .unwrap_or_else(|| def_name.to_string());
              // Reachable declarations may be compiled beneath a caller frame;
              // quoted signature nodes still identify their owning CodeEntry.
              let signature_owner = processed_args
                .iter()
                .find_map(|argument| source_location_in_namespace(argument, file_ns))
                .map(|location| location.def.to_string())
                .unwrap_or_else(|| trait_def_name.clone());
              let external_object = trait_definition_is_external_object(file_ns, &signature_owner);
              if !external_object && let Some((message, source)) = type_inference::check_trait_method_signatures(&processed_args) {
                return Err(
                  CalcitErr::use_msg_stack_location(
                    CalcitErrKind::Type,
                    message,
                    call_stack,
                    source_location_in_namespace(source, file_ns).or_else(|| call_location.clone()),
                  )
                  .with_code("E_TRAIT_METHOD_SIGNATURE"),
                );
              }
              object_safety::reject_non_object_safe_dyn_traits_in_deftrait(
                &format!("{file_ns}/{signature_owner}"),
                &processed_args,
                file_ns,
                scope_types,
                call_stack,
                call_location.as_ref(),
              )?;
              type_inference::check_trait_requires_declaration(&processed_args, scope_types, file_ns, &signature_owner)
                .map(|message| (message, "E_TRAIT_REQUIRES"))
                .or_else(|| {
                  type_inference::check_trait_associated_types_declaration(&processed_args, scope_types, file_ns, &signature_owner)
                    .map(|message| (message, "E_TRAIT_ASSOC_TYPE_UNKNOWN"))
                })
            }
            CalcitProc::NativeImplNew => type_inference::check_impl_associated_types_declaration(&processed_args, scope_types)
              .map(|(code, message)| (message, code)),
            CalcitProc::NativeStructImplTraits | CalcitProc::NativeEnumImplTraits => {
              type_inference::check_impl_attachment_coherence(&processed_args, scope_types).map(|(code, message)| (message, code))
            }
            _ => None,
          };
          if let Some((message, code)) = requires_error {
            return Err(CalcitErr::use_msg_stack_location_with_code(
              CalcitErrKind::Type,
              message,
              code,
              call_stack,
              call_location,
            ));
          }
          if matches!(proc, CalcitProc::NativeNamedEnumNew) {
            reject_strict_unproven_enum_payload(&processed_args, scope_types, file_ns, call_stack, call_location.clone())?;
          }
          // Known builtin callback contracts use the same ordinary input
          // proof as named/indirect calls. Other proc arguments keep their
          // existing policy; the audit validates all of them.
          if let Some(contract) = proc.get_type_signature()
            && (REQUIRE_ASSERTION_PROOF.with(Cell::get)
              || contract
                .arg_types
                .iter()
                .any(|argument| argument.resolve_to_nonoptional_fn().is_some())
              || (!calcit::is_bundled_core_ns(file_ns)
                && !processed_args
                  .iter()
                  .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
                && processed_args.iter().enumerate().any(|(idx, arg)| {
                  let Some(expected_slot) = contract.arg_types.get(idx).or_else(|| {
                    contract
                      .arg_types
                      .last()
                      .filter(|last| matches!(last.as_ref(), CalcitTypeAnnotation::Variadic(_)))
                  }) else {
                    return false;
                  };
                  let expected = match expected_slot.as_ref() {
                    CalcitTypeAnnotation::Variadic(inner) => inner.as_ref(),
                    other => other,
                  };
                  !expected.contains_type_var()
                    && !matches!(expected, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn)
                    && is_explicitly_open_expression(arg, scope_types)
                    && resolve_type_value(arg, scope_types).is_some_and(|actual| contains_dynamic_type(actual.as_ref()))
                })))
            && let CalcitTypeAnnotation::Fn(mut signature) =
              CalcitTypeAnnotation::from_proc_parts(contract.arg_types.clone(), contract.return_type.clone(), proc.arity())
          {
            if matches!(proc, CalcitProc::Foldl | CalcitProc::NativeListFoldl)
              && let Some(specialized) =
                type_checking::specialize_proc_callback_expected_types(*proc, &processed_args, scope_types, &signature.arg_types)
            {
              Arc::make_mut(&mut signature).arg_types = specialized;
            }
            let expanded_assoc_args;
            let assoc_args = if matches!(proc, CalcitProc::NativeMapAssoc)
              && processed_args
                .iter()
                .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
            {
              match type_inference::expand_literal_call_arguments(&processed_args) {
                Ok(arguments) => {
                  expanded_assoc_args = arguments;
                  Some(&expanded_assoc_args)
                }
                Err(_) => None,
              }
            } else {
              Some(&processed_args)
            };
            if matches!(proc, CalcitProc::NativeMapAssoc)
              && let Some(assoc_args) = assoc_args
              && assoc_args.len() >= 3
              && (assoc_args.len() - 1).is_multiple_of(2)
              && signature.arg_types.len() >= 3
            {
              let mut expected = vec![signature.arg_types[0].clone()];
              let pair = [signature.arg_types[1].clone(), signature.arg_types[2].clone()];
              for _ in 0..(assoc_args.len() - 1) / 2 {
                expected.extend(pair.iter().cloned());
              }
              let specialized = Arc::make_mut(&mut signature);
              specialized.arg_types = expected;
              specialized.rest_type = None;
            }
            reject_strict_unproven_generic_relation(
              &Calcit::Proc(*proc),
              &processed_args,
              &signature,
              scope_types,
              file_ns,
              call_stack,
              call_location.clone(),
            )?;
          }

          // Try predicate folding for type-predicate procs
          if let Some(specialized) =
            try_specialize_polymorphic_call(calcit::CORE_NS, proc.as_ref(), &processed_args, scope_types, file_ns)
          {
            return check_and_lower_specialized_struct_update(specialized, scope_types, file_ns, call_stack);
          }
        }

        // Check Local function call argument types if the local has a known Fn type
        // Also rewrite untyped enum args to named enums when the local fn expects an enum type.
        if let Some(Calcit::Local(local)) = ys.first() {
          let local_sym = local.sym.clone();
          let local_type_info = local.type_info.clone();
          let local_type = if matches!(*local_type_info, CalcitTypeAnnotation::Dynamic) {
            scope_types.get(&local_sym).cloned()
          } else {
            Some(local_type_info)
          };

          if let Some(ref ty) = local_type
            && let Some(fn_annot) = ty.resolve_to_fn()
            && let Some(rewritten) =
              try_rewrite_local_fn_enum_args_to_named_enums(&fn_annot, &local_sym, &processed_args, file_ns, &def_name, check_warnings)
          {
            ys = CalcitList::new_inner_from(&[ys.first().unwrap().to_owned()]);
            for (item, original) in rewritten.iter().zip(processed_args.iter()) {
              if item != original
                && let Calcit::List(constructor) = item
                && matches!(constructor.first(), Some(Calcit::Proc(CalcitProc::NativeNamedEnumNew)))
              {
                let constructor_args = constructor.drop_left();
                reject_strict_unproven_enum_payload(
                  &constructor_args,
                  scope_types,
                  file_ns,
                  call_stack,
                  call_info.call_location.clone(),
                )?;
                check_enum_construction(&constructor_args, scope_types, file_ns, &def_name, check_warnings);
              }
              ys = ys.push(item.to_owned());
            }
          }
          if let Some(Calcit::Local(local)) = ys.first() {
            let updated_args = CalcitList::from(ys.drop_left());
            if let Some(local_type) = local_type
              && let Some(signature) = local_type.resolve_to_fn()
            {
              reject_strict_dynamic_nominal_argument(&head_form, &updated_args, &signature, scope_types, file_ns, call_stack)?;
              reject_strict_unproven_generic_relation(
                &head_form,
                &updated_args,
                &signature,
                scope_types,
                file_ns,
                call_stack,
                call_info.call_location.clone(),
              )?;
            }
            check_local_fn_call_arg_types(&head_form, local, &updated_args, scope_types, &call_info, check_warnings);
            recheck_let_lambda_call(
              local,
              &updated_args,
              scope_types,
              file_ns,
              check_warnings,
              call_stack,
              call_info.call_location.as_ref(),
            )?;
          }
        }

        // A computed head, such as a dereferenced callback, owes the same
        // argument proof as a local with that signature.
        if let Some(head @ Calcit::List(_)) = ys.first()
          && let Some(signature) = resolve_type_value(head, scope_types).and_then(|annotation| annotation.resolve_to_fn())
        {
          let updated_args = CalcitList::from(ys.drop_left());
          reject_strict_dynamic_nominal_argument(head, &updated_args, &signature, scope_types, file_ns, call_stack)?;
          reject_strict_unproven_generic_relation(
            head,
            &updated_args,
            &signature,
            scope_types,
            file_ns,
            call_stack,
            call_info.call_location.clone(),
          )?;
          type_checking::check_resolved_fn_call_arg_types(
            head,
            &signature,
            &head.to_string(),
            &updated_args,
            scope_types,
            &call_info,
            check_warnings,
          );
        }

        // Eagerly execute type-slot procs during preprocessing so that TypeSlot
        // annotations can be resolved by the type checker within the same compilation.
        // Skip re-registration during speculative `:cases` replay because the base
        // pass already registered each declaration (and diagnosed real duplicates).
        if !in_case_body_verification()
          && let Some(Calcit::Proc(CalcitProc::DeftypeSlot)) = ys.first()
          && let Some(slot_name) = processed_args.first().and_then(|arg| match arg {
            Calcit::Tag(tag) => Some(Arc::from(tag.ref_str())),
            Calcit::Str(text) => Some(Arc::from(text.as_ref())),
            _ => None,
          })
        {
          register_type_slot(slot_name).map_err(|msg| {
            CalcitErr::use_msg_stack_location(CalcitErrKind::Unexpected, msg, call_stack, head.get_location())
              .with_code("E_TYPE_SLOT_DUPLICATE")
          })?;
        }
        // Handle &inspect-type: print type information for the given symbol
        if let Some(Calcit::Proc(CalcitProc::NativeInspectType)) = ys.first() {
          if let Some(first_arg) = processed_args.first() {
            // Look up the type of the symbol in scope_types
            let sym_name = match first_arg {
              Calcit::Symbol { sym, .. } => Some(sym.as_ref()),
              Calcit::Local(local) => Some(local.sym.as_ref()),
              _ => None,
            };
            let type_info = if let Some(name) = sym_name {
              scope_types.get(name).cloned().unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone())
            } else {
              infer_type_from_expr(first_arg, scope_types).unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone())
            };

            let loc = head.get_location().or_else(|| first_arg.get_location());
            if let Some(l) = loc {
              eprintln!(
                "[&inspect-type] in {}/{} {}\n  {} => {}",
                l.ns,
                l.def,
                format_inspect_type_coord(&l.coord),
                first_arg,
                type_info.describe()
              );
            } else {
              eprintln!(
                "[&inspect-type] in {}/{}\n  {} => {}",
                file_ns,
                def_name,
                first_arg,
                type_info.describe()
              );
            }

            if let Some(Calcit::Tag(tag)) = processed_args.get(1)
              && tag.ref_str().trim_start_matches(':') == "fail-on-dynamic"
              && matches!(*type_info, CalcitTypeAnnotation::Dynamic)
            {
              let msg = format!("&inspect-type failed to infer type for {first_arg}");
              gen_check_warning_code_at(msg, "E_INSPECT_TYPE_DYNAMIC", file_ns, head.get_location(), check_warnings);
            }
          }
          // Return Unit for &inspect-type
          return Ok(Calcit::Unit);
        }

        if let Some(call_head) = ys.first()
          && let Some(qualified_call) = qualify_trait_bound_method_call(call_head, &processed_args, scope_types, file_ns, &def_name)
        {
          return Ok(qualified_call);
        }

        if !has_spread
          && let Some(call_head) = ys.first()
          && let Some(optimized_call) = try_inline_trait_call(call_head, &processed_args, scope_types, &call_info, call_stack)?
        {
          return Ok(optimized_call);
        }

        if let Some(call_head) = ys.first()
          && let Some(lowered) = try_inline_and_lower_method_call(
            call_head,
            &processed_args,
            scope_defs,
            scope_types,
            file_ns,
            &call_info,
            call_location,
            call_stack,
          )?
        {
          return Ok(lowered);
        }

        if has_spread {
          ys = ys.prepend(Calcit::Syntax(CalcitSyntax::CallSpread, file_ns.into()));
          Ok(Calcit::from(CalcitList::List(ys)))
        } else {
          let items = ys.to_vec();
          let kind = classify_number_binary_call(&items[0], &items[1..], scope_types);
          Ok(Calcit::from(CalcitList::executable(items, kind)))
        }
      }
      h => {
        let loc = h.get_location();
        Err(
          CalcitErr::use_msg_stack_location(CalcitErrKind::Unexpected, format!("unknown head `{h}` in {xs}"), call_stack, loc)
            .with_code("E_UNKNOWN_HEAD"),
        )
      }
    },
  }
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

/// Check an `unreachable!` call and fold its call site into the message.
///
/// The surface form takes an optional String note. The lowered form is the
/// internal `&unreachable!` with one String: a literal when the note is
/// static, otherwise a `&str:concat` of the site prefix and the note, so every
/// backend reports where the impossible branch was reached. A separate proc
/// keeps re-preprocessing of lowered code from prefixing the message again.
pub(super) fn lower_unreachable_call(
  processed_args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) -> Result<Calcit, CalcitErr> {
  if processed_args
    .iter()
    .any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        "unreachable! takes its optional note directly; `&` spread is not supported",
        call_stack,
        call_location,
      )
      .with_code("E_PROC_ARITY"),
    );
  }
  if processed_args.len() > 1 {
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Arity,
        format!("unreachable! expects 0~1 arguments, got {}", processed_args.len()),
        call_stack,
        call_location,
      )
      .with_code("E_PROC_ARITY"),
    );
  }
  let proc_call_location = preferred_source_call_location(call_location, call_stack);
  let enclosing_def = proc_call_location
    .as_ref()
    .map(|location| location.def.to_string())
    .or_else(|| call_stack.0.first().map(|frame| frame.def.to_string()))
    .or_else(|| {
      builtins::meta::CURRENT_COMPILING_DEF.with(|current| {
        current
          .borrow()
          .as_deref()
          .and_then(runner::parse_ns_def)
          .filter(|(ns, _)| ns.as_ref() == file_ns)
          .map(|(_, def)| def.to_string())
      })
    })
    .unwrap_or_else(|| def_name.to_owned());
  let site = if enclosing_def == "??" {
    format!("unreachable! reached in {file_ns}")
  } else {
    format!("unreachable! reached in {file_ns}/{enclosing_def}")
  };
  let message = match processed_args.first() {
    None => Calcit::Str(Arc::from(site)),
    Some(Calcit::Str(note)) => Calcit::Str(Arc::from(format!("{site}: {note}"))),
    Some(note) => {
      check_proc_arg_types(
        &CalcitProc::Unreachable,
        processed_args,
        scope_types,
        file_ns,
        &enclosing_def,
        proc_call_location,
        check_warnings,
      );
      generated_call(vec![
        Calcit::Proc(CalcitProc::NativeStrConcat),
        Calcit::Str(Arc::from(format!("{site}: "))),
        note.to_owned(),
      ])
    }
  };
  Ok(generated_call(vec![Calcit::Proc(CalcitProc::NativeUnreachable), message]))
}
