use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn try_preprocess_tag_access_head(
  head_form: &Calcit,
  args: &CalcitList,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  def_name: &Arc<str>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  // `.:field receiver` (and `receiver.:field`) is receiver-first shorthand for
  // external-object properties and nominal Struct fields. Legacy Map / dynamic
  // `m.:field` shorthand was removed in 0.63.0 (`E_REMOVED_TAG_ACCESS`).
  if let Calcit::Method(field_name, calcit::MethodKind::TagAccess) = head_form {
    if args.len() == 1 {
      let receiver_type = resolve_type_value(&args[0], scope_types).or_else(|| {
        preprocess_expr(&args[0], scope_defs, scope_types, file_ns, check_warnings, call_stack)
          .ok()
          .and_then(|processed| resolve_type_value(&processed, scope_types))
      });
      if let Some(receiver_type) = receiver_type {
        if is_external_trait_field(receiver_type.as_ref(), field_name.as_ref()) {
          let typed_access = Calcit::Method(field_name.clone(), calcit::MethodKind::ExternalAccess(receiver_type));
          require_js_ffi_feature_for_operation(&typed_access, file_ns, def_name.as_ref(), check_warnings, call_stack)?;
          let processed_receiver = preprocess_expr(&args[0], scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
          return Ok(Some(Calcit::from(CalcitList::from(&[typed_access, processed_receiver]))));
        }
        if receiver_type.as_ref().resolve_to_struct().is_some() {
          let items = vec![Calcit::tag(field_name.as_ref()), args[0].clone()];
          return preprocess_expr(
            &Calcit::from(CalcitList::from(items.as_slice())),
            scope_defs,
            scope_types,
            file_ns,
            check_warnings,
            call_stack,
          )
          .map(Some);
        }
      }
    }
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Syntax,
      format!(
        "postfix `.:{field_name}` map-key / dynamic shorthand was removed in 0.63.0; use `(.get m :{field_name})` for explicit `Option<V>` lookup or define a nominal `defstruct` (and use `(:{field_name} x)` or `x.:{field_name}` on a typed Struct)"
      ),
      "E_REMOVED_TAG_ACCESS",
      call_stack,
      head_form.get_location().or_else(|| args.first().and_then(Calcit::get_location)),
    ));
  }

  Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn try_preprocess_postfix_access_or_method(
  direct_method_call: bool,
  inside_struct_match_expansion: bool,
  head_form: &Calcit,
  args: &CalcitList,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  def_name: &Arc<str>,
  call_info: &CallTypeCheckInfo,
  call_location: Option<NodeLocation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  if !direct_method_call && !args.is_empty() {
    let first_arg = &args[0];
    match first_arg {
      Calcit::Tag(field_tag) if args.len() == 1 => {
        if let Some(type_info) = resolve_type_value(head_form, scope_types) {
          if is_external_trait_field(type_info.as_ref(), field_tag.ref_str()) {
            let typed_access = Calcit::Method(Arc::from(field_tag.ref_str()), calcit::MethodKind::ExternalAccess(type_info));
            require_js_ffi_feature_for_operation(&typed_access, file_ns, def_name.as_ref(), check_warnings, call_stack)?;
            return Ok(Some(Calcit::from(CalcitList::from(&[typed_access, head_form.clone()]))));
          }
          if let Some(struct_def) = type_info.as_ref().resolve_to_struct()
            && let Some(idx) = struct_def.index_of(field_tag.ref_str())
          {
            // Rewrite to (&struct:nth expr idx :field-tag) — same as the existing
            // `(:tag expr)` rewrite, works in both Rust runtime and JS codegen.
            // A nominal struct has a fixed field set, so this returns the field
            // directly rather than wrapping it in Option.
            let items: Vec<Calcit> = vec![
              Calcit::Proc(CalcitProc::NativeStructNth),
              head_form.clone(),
              Calcit::Number(idx as f64),
              Calcit::Tag(field_tag.to_owned()),
            ];
            let nth_call = Calcit::from(CalcitList::from(items.as_slice()));
            if post_lowering::enabled() {
              let Calcit::List(nth_items) = &nth_call else {
                unreachable!("nth_call is a list");
              };
              let before_head = nth_items[1].clone();
              let before_tag = first_arg.to_owned();
              post_lowering::record_rewrite(
                post_lowering::RewriteOrigin::TagFieldAccess,
                move || Calcit::from(CalcitList::from(&[before_head, before_tag])),
                &nth_call,
                scope_types,
                call_location.or_else(|| first_arg.get_location()),
              );
            }
            return Ok(Some(nth_call));
          }

          if type_info.as_ref().resolve_to_struct().is_some() {
            if def_name.as_ref() != GENERATED_DEF && !inside_struct_match_expansion {
              check_field_in_struct(head_form, first_arg, scope_types, file_ns, check_warnings);
            }
            return Ok(Some(Calcit::from(CalcitList::from(&[
              Calcit::Proc(CalcitProc::NativeStructGet),
              head_form.clone(),
              first_arg.to_owned(),
            ]))));
          }
          if is_anonymous_struct_type(type_info.as_ref()) {
            warn_required_struct_field_type(
              field_tag.ref_str(),
              head_form,
              Some(type_info.as_ref()),
              RequiredStructFieldWarningContext {
                file_ns,
                def_name: def_name.as_ref(),
                location: first_arg.get_location(),
                call_stack,
              },
              check_warnings,
            );
            return Ok(Some(Calcit::from(CalcitList::from(&[
              Calcit::Proc(CalcitProc::NativeStructGet),
              head_form.clone(),
              first_arg.to_owned(),
            ]))));
          }
        }
        // For non-struct types (Dynamic, Fn, etc.), silently fall through —
        // `:tag` is a normal argument like `(list :a)` or `(f :a)`.
      }
      Calcit::Method(method_name, method_kind) => {
        // Postfix `(v .method)` on a union value must fail before typed lowering.
        union_types::reject_union_method_receiver(method_name, head_form, scope_types, call_stack)?;
        // Only handle Invoke kinds (regular Calcit method calls)
        if matches!(method_kind, calcit::MethodKind::Invoke(_))
          && let Some(type_info) = resolve_type_value(head_form, scope_types)
        {
          // Non-callable static receivers always use method syntax, including
          // unknown methods. Callable receivers still accept method values as
          // ordinary arguments, such as `(f .map)`.
          let is_nominal_or_trait = type_info.as_ref().resolve_to_struct().is_some()
            || type_info.as_ref().resolve_to_enum().is_some()
            // A quoted named type can remain as a TypeRef while the core value is
            // bootstrapping. It is still explicit static evidence, and normal
            // method dispatch/codegen does not require resolving its impl table.
            || matches!(type_info.as_ref(), CalcitTypeAnnotation::TypeRef(..))
            || trait_list_for_receiver(type_info.as_ref(), scope_types).is_some();
          let static_methods = static_method_descriptors(type_info.as_ref());
          let has_static_receiver = static_methods.is_some()
            && type_info.resolve_to_fn().is_none()
            && !matches!(type_info.as_ref(), CalcitTypeAnnotation::DynFn | CalcitTypeAnnotation::TypeVar(_));
          let has_known_method = static_methods.is_some_and(|methods| {
            let expected = format!(".{method_name}");
            methods.iter().any(|method| method.name == expected)
          });
          // `Show` and `Debug` are presentation contracts. Keep them on the
          // typed-method path whenever the receiver has a static Calcit type:
          // an omitted `Show` implementation must be a type error rather than
          // silently becoming a prefix argument. Dynamic and external JS
          // values retain the existing escape hatch.
          let is_display_contract = matches!(method_name.as_ref(), "show" | "debug")
            && !matches!(type_info.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::JsObject);

          // A retired method name stays on the typed path so validation can
          // report the migration instead of a confusing prefix-call failure.
          let is_retired_method = retired_method_migration(type_info.as_ref(), method_name.as_ref()).is_some();
          if is_retired_method {
            reject_retired_method_call(type_info.as_ref(), method_name, call_stack, call_location.clone())?;
          }

          if is_nominal_or_trait || has_static_receiver || has_known_method || is_display_contract || is_retired_method {
            // Rewrite to (.method expr remaining_args...) — already handled by codegen
            let is_external = trait_list_for_receiver(type_info.as_ref(), scope_types)
              .is_some_and(|traits| traits.iter().any(|trait_def| trait_is_external_object(trait_def.as_ref())));
            let method_kind = if is_external {
              HostSinkFrame::mark_current_sink();
              calcit::MethodKind::ExternalInvoke(type_info.clone())
            } else {
              calcit::MethodKind::Invoke(type_info.clone())
            };
            let typed_method = Calcit::Method(method_name.clone(), method_kind);
            let mut contextual_args = vec![head_form.clone()];
            for arg in args.iter().skip(1) {
              contextual_args.push(resolve_callback_constructor(
                arg,
                scope_defs,
                scope_types,
                file_ns,
                check_warnings,
                call_stack,
              )?);
            }
            let method_context = expected_method_argument_types(
              type_info.as_ref(),
              method_name.as_ref(),
              &CalcitList::from(contextual_args.as_slice()),
              scope_types,
            );
            let expected_method_args = method_context.as_ref().map(|context| context.argument_types.as_slice());
            let mut processed_args = CalcitList::new_inner_from(std::slice::from_ref(head_form));
            for (arg_idx, arg) in args.iter().skip(1).enumerate() {
              let processed = preprocess_argument_with_context(
                arg,
                expected_method_args.and_then(|types| types.get(arg_idx)).map(|annotation| {
                  (
                    annotation,
                    method_context.as_ref().is_some_and(|context| context.receiver_specialized),
                    method_context
                      .as_ref()
                      .map_or(&[][..], |context| context.callee_owned_generics.as_slice()),
                  )
                }),
                scope_defs,
                scope_types,
                file_ns,
                check_warnings,
                call_stack,
              );
              processed_args = processed_args.push(processed?);
            }
            let processed_args = CalcitList::from(processed_args);
            reject_known_non_list_spreads(&processed_args, scope_types, call_stack, call_location.clone())?;
            for arg in processed_args.iter().skip(1) {
              check_value_position_nil_branch(
                arg,
                "method argument",
                NilBranchPolicy::RejectAll,
                scope_types,
                file_ns,
                call_stack,
                None,
              )?;
            }
            reject_pending_async_arguments(&typed_method, &processed_args, scope_types, call_stack)?;
            // A let-bound lambda compiled at this use had only its placeholder
            // type when the contract was first specialized (#2637); recompute it
            // from the processed arguments so the callable gate sees the lambda.
            let method_context = if contextual_args.iter().skip(1).any(|arg| {
              matches!(arg, Calcit::Symbol { sym, .. } if scope_types.get(sym).is_some_and(|current| {
                DEFERRED_LET_LAMBDAS.with(|stack| stack.borrow().iter().any(|entry| entry.sym == *sym && !Arc::ptr_eq(&entry.placeholder, current)))
              }))
            }) {
              expected_method_argument_types(type_info.as_ref(), method_name.as_ref(), &processed_args, scope_types).or(method_context)
            } else {
              method_context
            };
            let expected_method_args = method_context.as_ref().map(|context| context.argument_types.as_slice());
            if let Some(expected_method_args) = expected_method_args
              && let Ok(method_args) = processed_args.skip(1)
            {
              reject_strict_unproven_specialized_contract(
                &typed_method,
                &method_args,
                expected_method_args,
                method_context.as_ref().is_some_and(|context| context.receiver_specialized),
                scope_types,
                file_ns,
                call_stack,
              )?;
            }
            if strict_types_enabled()
              || is_display_contract
              || retired_trait_reachable_method_migration(type_info.as_ref(), method_name.as_ref()).is_some()
            {
              validate_method_call(&typed_method, &processed_args, scope_types, file_ns, call_stack)?;
            }
            check_struct_method_args(
              &typed_method,
              &processed_args,
              scope_types,
              file_ns,
              def_name,
              preferred_source_call_location(call_location.clone(), call_stack),
              check_warnings,
            );
            warn_on_option_erased_to_nil(&typed_method, &processed_args, scope_types, file_ns, call_stack);
            require_js_ffi_feature_for_operation(&typed_method, file_ns, def_name.as_ref(), check_warnings, call_stack)?;
            warn_on_method_name_conflict(
              &typed_method,
              &processed_args,
              scope_types,
              file_ns,
              def_name.as_ref(),
              check_warnings,
            );

            if let Some(qualified_call) =
              qualify_trait_bound_method_call(&typed_method, &processed_args, scope_types, file_ns, def_name)
            {
              return Ok(Some(qualified_call));
            }

            // Postfix syntax is normalized here rather than flowing through the
            // generic prefix-call branch below. Specialize it before returning
            // so typed source such as `m .keys` reaches codegen with the direct
            // `&scope:name` callable as its head instead of `invoke-method`.
            if let Some(lowered) = try_inline_and_lower_method_call(
              &typed_method,
              &processed_args,
              scope_defs,
              scope_types,
              file_ns,
              call_info,
              call_location,
              call_stack,
            )? {
              return Ok(Some(lowered));
            }

            return Ok(Some(build_inlined_call(typed_method, &processed_args, scope_types, file_ns)));
          }
          // For non-struct/trait types (Dynamic, Fn, etc.), silently fall through —
          // `.method` is a normal argument.
        }
        if file_ns != calcit::CORE_NS {
          let receiver_type = resolve_type_value(head_form, scope_types);
          let receiver_cause = classify_dynamic_dispatch_receiver(receiver_type.as_deref(), current_function_has_js_ffi_feature());
          if let Some(receiver_cause) = receiver_cause {
            let location = head_form.get_location().or_else(|| first_arg.get_location());
            if matches!(method_kind, calcit::MethodKind::Invoke(_))
              && let Some((receiver_requirement, helper_hint)) = dynamic_nominal_method_requirement(method_name.as_ref())
            {
              if strict_types_enabled() && should_emit_project_source_lint(file_ns) {
                return Err(CalcitErr::use_msg_stack_location_with_code(
                  CalcitErrKind::Type,
                  format!(
                    "postfix nominal method `.{method_name}` cannot be statically specialized because its receiver source is {}; provide a statically known {receiver_requirement} schema or call {helper_hint} at an explicit open boundary",
                    receiver_cause.label(),
                  ),
                  "E_DYNAMIC_POSTFIX_METHOD",
                  call_stack,
                  location,
                ));
              }
              let message = format!(
                "[Error] postfix nominal method `.{method_name}` requires a statically known {receiver_requirement} receiver in {file_ns}/{def_name}, but its receiver source is {}; narrow it with a schema/assertion before using method syntax, or call {helper_hint} at an intentional Dynamic boundary",
                receiver_cause.label(),
              );
              gen_check_warning_code_at(message, "E_DYNAMIC_NOMINAL_METHOD_RECEIVER", file_ns, location, check_warnings);
            } else {
              if strict_types_enabled() && should_emit_project_source_lint(file_ns) {
                return Err(CalcitErr::use_msg_stack_location_with_code(
                  CalcitErrKind::Type,
                  format!(
                    "postfix method `.{method_name}` cannot be statically specialized because its receiver source is {}; {}",
                    receiver_cause.label(),
                    receiver_cause.migration(),
                  ),
                  "E_DYNAMIC_POSTFIX_METHOD",
                  call_stack,
                  location,
                ));
              }
              if warn_dyn_method_enabled() {
                let message = format!(
                  "[Warn] postfix method `.{method_name}` cannot be statically specialized in {file_ns}/{def_name} because its receiver source is {}; {}",
                  receiver_cause.label(),
                  receiver_cause.migration(),
                );
                gen_check_warning_code_at(message, "P_DYNAMIC_POSTFIX_METHOD", file_ns, location, check_warnings);
              }
            }
          }
        }
      }
      _ => {}
    }
  }

  Ok(None)
}
