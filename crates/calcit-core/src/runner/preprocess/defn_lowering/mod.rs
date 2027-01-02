//! Lowering and type checking for `defn`, `defmacro`, `defwasm-export`, and `defwasm-import`.

mod closure_capture;
mod nil_branch;
mod params;
mod replay;
mod return_checks;
mod schema;
mod tail_calls;

use super::*;

pub(super) use closure_capture::{captures_pass_binding, checked_function_hint};
#[cfg(test)]
pub(super) use nil_branch::check_function_return_nil_branch;
pub(super) use nil_branch::{NilBranchPolicy, check_value_position_nil_branch, reported_implicit_nil_branch};
#[cfg(test)]
pub(super) use params::strict_macro_body_parameter_types;
pub(super) use params::{check_symbol, validate_annotation_types};
#[cfg(test)]
pub(super) use replay::discard_duplicate_replay_warnings;
pub(super) use replay::{body_for_parameter_recheck, verify_defn_cases};
#[cfg(test)]
pub(super) use return_checks::reject_strict_nil_for_unit_return;
pub(super) use return_checks::{reject_strict_bare_enum_constructor_comparison, reject_strict_bare_enum_constructor_value};
#[cfg(test)]
pub(super) use tail_calls::lower_direct_self_tail_call;

pub fn preprocess_defn(
  head: &CalcitSyntax,
  head_ns: &str,
  args: &CalcitList,
  ctx: &mut PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  if let Some(desugared) = params::desugar_destructured_defn_args(head, args, ctx)? {
    return preprocess_defn(head, head_ns, &desugared, ctx);
  }
  // println!("defn args: {}", primes::CrListWrap(args.to_owned()));
  let mut xs: FingerVec<Calcit> = FingerVec::from(&[Calcit::Syntax(head.to_owned(), Arc::from(head_ns))]);
  match (args.first(), args.get(1)) {
    (
      Some(Calcit::Symbol {
        sym: def_name,
        info,
        location,
        ..
      }),
      Some(Calcit::List(ys)),
    ) => {
      let source_owned = program::has_def_code(ctx.file_ns, def_name.as_ref());
      let generated_by_macro = call_stack_contains_macro(ctx.call_stack) && !source_owned;
      let definition_location = NodeLocation::new(
        info.at_ns.to_owned(),
        info.at_def.to_owned(),
        location.to_owned().unwrap_or_default(),
      );

      let params::ParsedDefnParams {
        mut zs,
        param_symbols,
        has_marked_args,
        body_defs,
        mut body_types,
      } = params::parse_defn_params(head, def_name.as_ref(), args, ys, &definition_location, ctx)?;

      xs = xs.push_right(Calcit::Symbol {
        sym: def_name.to_owned(),
        info: Arc::new(CalcitSymbolInfo {
          at_ns: info.at_ns.to_owned(),
          at_def: info.at_def.to_owned(),
        }),
        location: location.to_owned(),
      });

      // A macro can reach a different source definition while retaining its
      // caller in `at_def`. Only a real Snapshot definition owns a public
      // schema; nested named callbacks use their local expected function type.
      let source_top_level_definition = source_owned;
      let def_schema = if source_top_level_definition {
        let source = program::lookup_def_schema(ctx.file_ns, def_name.as_ref());
        match source.as_ref() {
          // The source contract stays canonical data. Its owned quantifiers
          // acquire rigid identities only in this definition's lexical body.
          CalcitTypeAnnotation::Fn(signature) if !signature.generics.is_empty() => {
            Arc::new(CalcitTypeAnnotation::Fn(Arc::new(signature.with_lexical_binders())))
          }
          _ => source,
        }
      } else {
        calcit::DYNAMIC_TYPE.clone()
      };
      if source_top_level_definition {
        body_types.clear_generics();
      }
      match def_schema.as_ref() {
        CalcitTypeAnnotation::Fn(signature) => body_types.bind_generics(&signature.generics),
        CalcitTypeAnnotation::Macro(signature) => body_types.bind_generics(&signature.generics),
        _ => {}
      }
      let strict_generated_by_macro = strict_types_enabled() && generated_by_macro;
      let lexical_generics = body_types.generic_names();

      let body_fn_hint = schema::extract_and_validate_body_fn_hint(
        head,
        def_name.as_ref(),
        args,
        def_schema.as_ref(),
        &body_types,
        &lexical_generics,
        &definition_location,
        ctx,
      )?;
      let has_body_fn_hint = body_fn_hint.signature.is_some();

      let infer_helper_schema = schema::validate_top_level_defn_schema(
        head,
        def_name.as_ref(),
        args,
        ys,
        source_top_level_definition,
        &def_schema,
        has_body_fn_hint,
        &definition_location,
        ctx,
      )?;

      if let Some(lowered_js_ffi) = schema::try_lower_embedded_js_ffi_defn(
        head,
        def_name.as_ref(),
        info,
        source_top_level_definition,
        &def_schema,
        &mut zs,
        &xs,
        &definition_location,
        ctx,
      )? {
        return Ok(lowered_js_ffi);
      }

      let (
        schema::ResolvedFnContract {
          expected_callee_owned_generics,
          borrows_capture_refinements,
          has_contextual_contract,
          check_contextual_return,
          offered_return,
          expected_fn_schema,
          redundant_hint_pending,
          infer_contextual_callback,
          contextual_return_constraint,
          mut effective_fn_schema,
        },
        body_fn_hint_source,
      ) = schema::resolve_effective_fn_contract(
        head,
        def_name.as_ref(),
        args,
        ys,
        &zs,
        &param_symbols,
        source_owned,
        source_top_level_definition,
        &def_schema,
        body_fn_hint,
        &mut body_types,
        &definition_location,
        ctx,
      )?;

      let mut recur_param_types = params::bind_fn_parameters_in_scope(
        effective_fn_schema.as_deref(),
        &param_symbols,
        &mut zs,
        &mut body_types,
        ctx.file_ns,
      );
      xs = xs.push_right(Calcit::from(zs.clone()));

      let mut to_skip = 2;
      let mut processed_body: Vec<Calcit> = vec![];

      if let CalcitTypeAnnotation::Fn(fn_annot) = def_schema.as_ref() {
        let schema_calcit = fn_annot.to_schema_calcit();
        let schema_hint = checked_function_hint(
          vec![Calcit::Syntax(CalcitSyntax::HintFn, Arc::from(ctx.file_ns)), schema_calcit],
          fn_annot.clone(),
          false,
          ctx.file_ns,
          ctx.scope_types,
        );
        processed_body.push(schema_hint.to_owned());
        xs = xs.push_right(schema_hint);
      }

      let (prev_features, feature_scope, _open_reason_scope) = params::enter_defn_feature_scopes(
        def_schema.as_ref(),
        effective_fn_schema.as_ref(),
        source_top_level_definition,
        generated_by_macro,
      );
      let _host_nullish_scope = HostNullishReturnScope::enter(host_nullish_return_forms(
        args,
        effective_fn_schema
          .as_ref()
          .is_some_and(|signature| matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Nullable(_))),
      ));
      let verify_cases_schema = if source_top_level_definition
        && matches!(head, CalcitSyntax::Defn)
        && info.at_ns.as_ref() == ctx.file_ns
        && info.at_def.as_ref() == def_name.as_ref()
        && let CalcitTypeAnnotation::Fn(signature) = def_schema.as_ref()
        && !signature.cases.is_empty()
        // Low-level core `:open :intrinsic` defs dispatch through internal `&`-primitives
        // and dynamic method fallbacks whose contracts are verified by core `:tests`.
        && signature.open_reason.0 != Some(calcit::FnOpenReason::Intrinsic)
      {
        Some(signature.clone())
      } else {
        None
      };
      let _source_replay_scope = source_replay::Scope::enter_function(
        ys,
        borrows_capture_refinements
          || verify_cases_schema.is_some()
          || redundant_hint_pending.is_some()
          || (!source_top_level_definition
            && !has_marked_args
            && !has_body_fn_hint
            && recur_param_types
              .iter()
              .any(|parameter| type_inference::has_inferred_empty_slot(parameter))),
      );

      if !source_top_level_definition
        && !has_marked_args
        && !has_body_fn_hint
        && recur_param_types
          .iter()
          .any(|parameter| type_inference::has_inferred_empty_slot(parameter))
      {
        params::solve_recursive_callback_inputs(
          args,
          &param_symbols,
          &mut zs,
          &mut xs,
          &body_defs,
          &mut body_types,
          &mut effective_fn_schema,
          &mut recur_param_types,
          ctx,
        )?;
      }
      // A `recur` in this body is an argument list for these parameters (#2733).
      body_types
        .set_recur_parameters((!has_marked_args && !matches!(head, CalcitSyntax::Defmacro)).then_some(recur_param_types.as_slice()));
      // Only the definition's own parameters, not those of a nested `fn`,
      // collect call-site evidence for its `E_BROAD_TYPE` notes.
      if info.at_ns.as_ref() == ctx.file_ns && info.at_def.as_ref() == def_name.as_ref() {
        body_types.mark_defn_parameters(&param_symbols);
      }
      let mut proof_bindings = proof_provenance::BindingScope::new();
      for parameter in &zs {
        proof_bindings.bind(parameter, None, &body_types);
      }
      // Proven collection members are independent input evidence. Inferred
      // placeholders (e.g. heterogeneous pair slots or loop inputs) are not
      // declarations of Dynamic and must not acquire an explicit-open mark.
      let declared_contract = has_body_fn_hint || has_contextual_contract || matches!(def_schema.as_ref(), CalcitTypeAnnotation::Fn(_));
      let mut explicit_open_bindings = explicit_open::ExplicitOpenScope::new();
      for parameter in &zs {
        let open = declared_contract && matches!(parameter, Calcit::Local(local) if contains_dynamic_type(local.type_info.as_ref()));
        explicit_open_bindings.bind(parameter, open);
      }

      let mut unhinted_replay_scope = redundant_hint_pending.as_ref().map(|_| body_types.clone());
      let initial_body_types = borrows_capture_refinements.then(|| body_types.clone());
      let initial_forms = borrows_capture_refinements.then(|| xs.clone());
      let initial_processed_body = borrows_capture_refinements.then(|| processed_body.clone());
      let initial_warnings = ctx.check_warnings.borrow().len();
      let initial_advisories = advisories_len();
      let mut initial_trace = replay::TraceCheckpoint::capture();
      let initial_proof_errors = session::with_session(|s| {
        s.audit
          .proof_error_collector
          .borrow()
          .as_ref()
          .map(|collector| collector.errors.len())
      });

      // The declared result is what the last body form is expected to produce
      // (#2637, #2733).
      let tail_result = effective_fn_schema
        .as_ref()
        .filter(|signature| !signature.is_async_invocation())
        .map(|signature| {
          let local = resolve_local_type_refs_for_body(signature.return_type.clone(), &body_types);
          tail_context::Expected {
            annotation: resolve_namespace_type_refs_for_body(local, ctx.file_ns),
            position: "return value".into(),
            location: ctx.call_location.clone().or_else(|| Some(definition_location.clone())),
            callback: None,
          }
        });
      // A callback whose own contract leaves the result to inference takes
      // the result its caller is expected to produce (#2733).
      let tail_result = match (tail_result, offered_return) {
        (Some(expected), Some(offered)) if infer_contextual_callback && expected.annotation.contains_type_var() => {
          Some(tail_context::Expected {
            annotation: offered,
            position: "callback result".into(),
            ..expected
          })
        }
        (tail_result, _) => tail_result,
      };
      // The returned form is the last one that is not a function hint.
      let tail_index = args
        .iter()
        .enumerate()
        .skip(2)
        .filter(|(_, form)| !is_source_hint_form(form))
        .map(|(index, _)| index)
        .last();
      let mut body_position = 0;
      let declaring_ns = ctx.file_ns;
      let retain_fn_hint = |source: &Calcit, form: Calcit| {
        if body_fn_hint_source.as_ref() == Some(source)
          && let Some(signature) = effective_fn_schema.as_ref()
          && let Calcit::List(items) = &form
        {
          checked_function_hint(items.to_vec(), signature.clone(), false, declaring_ns, ctx.scope_types)
        } else {
          form
        }
      };

      args.traverse_result::<CalcitErr>(&mut |a| {
        let index = body_position;
        body_position += 1;
        if to_skip > 0 {
          to_skip -= 1;
          return Ok(());
        }
        let _tail = tail_context::TailScope::offer(if Some(index) == tail_index { tail_result.clone() } else { None });
        let form = retain_fn_hint(
          a,
          preprocess_expr(a, &body_defs, &mut body_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack)?,
        );
        condition_evidence::establish_normal_exit(&form, &mut body_types);
        processed_body.push(form.clone());
        xs = xs.push_right(form);
        Ok(())
      })?;

      if let Some(initial_scope) = initial_body_types
        && has_assignable_refinements(&initial_scope)
        && processed_body.iter().any(body_contains_recur)
        && processed_body
          .iter()
          .any(|form| !condition_evidence::preserves_locals(form, &initial_scope))
      {
        replay::replay_body_without_assignable_refinements(
          args,
          info,
          &body_defs,
          &mut body_types,
          &mut xs,
          &mut processed_body,
          initial_scope.clone(),
          initial_forms.expect("borrowed capture scope retains its function header"),
          initial_processed_body.expect("borrowed capture scope retains its schema hint"),
          initial_warnings,
          initial_advisories,
          &mut initial_trace,
          initial_proof_errors,
          tail_index,
          tail_result.as_ref(),
          &retain_fn_hint,
          ctx,
        )?;
        if let Some(ref mut replay_scope) = unhinted_replay_scope {
          *replay_scope = initial_scope;
          invalidate_assignable_refinements(replay_scope);
        }
      }

      if infer_helper_schema {
        schema::infer_zero_arg_helper_schema(
          head,
          def_name.as_ref(),
          &def_schema,
          &body_types,
          &mut xs,
          &mut processed_body,
          &mut effective_fn_schema,
          &prev_features,
          &definition_location,
          ctx,
        )?;
      }

      let detected_return_type = return_checks::detect_body_return_type(
        &processed_body,
        &lexical_generics,
        strict_generated_by_macro,
        infer_contextual_callback,
        has_marked_args,
        expected_fn_schema.as_ref(),
        &body_types,
        &recur_param_types,
      );
      let open_contextual_output = return_checks::compute_open_contextual_output(
        infer_contextual_callback,
        expected_fn_schema.as_ref(),
        &expected_callee_owned_generics,
      );
      let mut generated_fn_schema = closure_capture::build_generated_fn_schema(
        def_schema.as_ref(),
        strict_generated_by_macro,
        infer_contextual_callback,
        check_contextual_return,
        open_contextual_output.as_ref(),
        expected_fn_schema.as_ref(),
        effective_fn_schema.as_ref(),
        &detected_return_type,
        prev_features.as_ref(),
      );
      let captures_pass_callback = !source_top_level_definition
        && matches!(head, CalcitSyntax::Defn)
        && captures_pass_binding(&zs, &processed_body, ctx.scope_types, ctx.file_ns);
      if captures_pass_callback {
        closure_capture::propagate_captured_pass_feature(
          &zs,
          &mut processed_body,
          &mut xs,
          &mut effective_fn_schema,
          &mut generated_fn_schema,
          &detected_return_type,
          ctx.file_ns,
          ctx.scope_types,
        );
      }
      if let Some(fn_annot) = generated_fn_schema.as_ref() {
        let schema_hint = checked_function_hint(
          vec![
            Calcit::Syntax(CalcitSyntax::HintFn, Arc::from(ctx.file_ns)),
            fn_annot.to_schema_calcit(),
          ],
          fn_annot.clone(),
          true,
          ctx.file_ns,
          ctx.scope_types,
        );
        processed_body.push(schema_hint.clone());
        xs = xs.push_right(schema_hint);
      }
      let (return_type_hint, checked_return_type) = return_checks::resolve_return_check_targets(
        generated_fn_schema.as_ref(),
        effective_fn_schema.as_ref(),
        expected_fn_schema.as_ref(),
        &detected_return_type,
        open_contextual_output,
        check_contextual_return,
        has_body_fn_hint,
        contextual_return_constraint,
        &expected_callee_owned_generics,
        &body_types,
      );
      if matches!(head, CalcitSyntax::Defmacro) {
        super::macro_purity::check_defmacro_body(
          ctx.file_ns,
          def_name.as_ref(),
          &processed_body,
          ctx.call_stack,
          &definition_location,
        )?;
      }
      if !matches!(head, CalcitSyntax::DefWasmImport) {
        // A declared `-> Dynamic` return admits explicit `nil` joins (`if cond val nil`),
        // while 2-arg `if` (`MissingElse -> &unit`) and unannotated lambdas are rejected.
        let explicit_dynamic_return = matches!(
          CalcitTypeAnnotation::expand_value_type_aliases(&return_type_hint).as_ref(),
          CalcitTypeAnnotation::Dynamic
        ) && (has_body_fn_hint || (source_top_level_definition && effective_fn_schema.is_some()));
        return_checks::check_fn_body_return(
          &processed_body,
          &return_type_hint,
          &checked_return_type,
          explicit_dynamic_return,
          effective_fn_schema
            .as_ref()
            .is_some_and(|signature| signature.is_async_invocation()),
          &body_types,
          (!has_marked_args && !matches!(head, CalcitSyntax::Defmacro)).then_some(recur_param_types.as_slice()),
          ctx.file_ns,
          def_name.as_ref(),
          &definition_location,
          ctx.call_location.as_ref(),
          ctx.call_stack,
          ctx.check_warnings,
        )?;

        if let Some(base_signature) = verify_cases_schema.as_ref() {
          verify_defn_cases(
            base_signature,
            effective_fn_schema
              .as_ref()
              .is_some_and(|signature| signature.is_async_invocation()),
            tail_result.as_ref(),
            def_name.as_ref(),
            info,
            args,
            &zs,
            &param_symbols,
            &body_defs,
            has_marked_args,
            tail_index,
            &definition_location,
            ctx,
          )?;
        }

        tail_calls::check_defn_recur_calls(
          head,
          &processed_body,
          has_marked_args,
          param_symbols.len(),
          &recur_param_types,
          &body_types,
          ctx.file_ns,
          def_name.as_ref(),
          ctx.check_warnings,
        );

        if let (Some(pending), Some(unhinted_initial)) = (redundant_hint_pending.as_ref(), unhinted_replay_scope.as_ref()) {
          replay::verify_redundant_hint_without_body_hint(
            pending,
            head,
            def_name.as_ref(),
            info,
            args,
            &zs,
            &body_defs,
            unhinted_initial,
            &lexical_generics,
            &recur_param_types,
            has_marked_args,
            tail_index,
            body_fn_hint_source.as_ref(),
            def_schema.as_ref(),
            &prev_features,
            source_top_level_definition,
            generated_by_macro,
            strict_generated_by_macro,
            &definition_location,
            ctx,
          );
        }
      }

      // Restore previous function features
      drop(feature_scope);

      let mut forms = xs.to_vec();
      if source_top_level_definition && matches!(head, CalcitSyntax::Defn) && !has_marked_args && args.len() > 2 {
        tail_calls::lower_self_tail_calls_in_defn(
          &mut forms,
          generated_fn_schema.is_some(),
          param_symbols.len(),
          &recur_param_types,
          &body_types,
          ctx.file_ns,
          def_name.as_ref(),
          ctx.check_warnings,
        );
      }
      // Propagate captured empty BufList<Never> -> BufList<T> refinements to the outer scope.
      let refined_bufs: Vec<_> = ctx
        .scope_types
        .iter()
        .filter_map(|(name, current)| {
          if param_symbols.iter().any(|p| p == name) {
            return None;
          }
          if matches!(current.as_ref(), CalcitTypeAnnotation::BufList(inner) if matches!(inner.as_ref(), CalcitTypeAnnotation::Never))
            && let Some(after) = body_types.get(name)
            && matches!(after.as_ref(), CalcitTypeAnnotation::BufList(inner) if !matches!(inner.as_ref(), CalcitTypeAnnotation::Never))
          {
            Some((name.clone(), after.clone()))
          } else {
            None
          }
        })
        .collect();
      for (name, annotation) in refined_bufs {
        ctx.scope_types.annotate(name, annotation);
      }

      Ok(Calcit::from(forms))
    }
    (Some(a), Some(b)) => Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Syntax,
        format!("defn/defmacro expected name and args: {a} {b}"),
        ctx.call_stack,
        a.get_location().or_else(|| b.get_location()),
      )
      .with_code("E_SYNTAX"),
    ),
    (a, b) => {
      let loc = a
        .and_then(|node| node.get_location())
        .or_else(|| b.and_then(|node| node.get_location()));
      Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Syntax,
          format!("defn or defmacro expected name and args, got: {a:?} {b:?}",),
          ctx.call_stack,
          loc,
        )
        .with_code("E_SYNTAX"),
      )
    }
  }
}
