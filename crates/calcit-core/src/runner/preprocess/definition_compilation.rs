use super::*;

fn store_preprocessed_compiled_output(
  ns: &str,
  def: &str,
  source_code: &Calcit,
  resolved_code: &Calcit,
  stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let schema = program::lookup_def_schema(ns, def);
  let proven_guard = validate_predicate_guard(ns, def, source_code, resolved_code, &schema, stack)?;
  let preprocessed_code = resolved_code.to_owned();
  let codegen_form = resolved_code.to_owned();
  let deps = program::collect_compiled_deps(&codegen_form);
  let type_summary = calcit::CalcitTypeAnnotation::summarize_code(source_code).map(Arc::from);
  let doc: Arc<str> = program::lookup_def_doc(ns, def).map(Arc::from).unwrap_or_else(|| Arc::from(""));
  let doc_ptr = Arc::as_ptr(&doc).cast::<u8>() as usize;
  program::store_compiled_output(
    ns,
    def,
    program::CompiledDefPayload {
      version_id: 0,
      preprocessed_code,
      codegen_form,
      deps,
      type_summary,
      source_code: Some(source_code.to_owned()),
      schema,
      proven_guard,
      synthesized_impl: None,
      doc,
      examples: program::lookup_def_examples(ns, def).unwrap_or_default(),
    },
  );
  COMPILED_DEF_TARGETS
    .write()
    .expect("write compiled def targets")
    .insert((Arc::from(ns), Arc::from(def)), (doc_ptr, program::active_entry_target()));
  Ok(())
}

fn validate_predicate_guard(
  ns: &str,
  def: &str,
  source: &Calcit,
  resolved: &Calcit,
  schema: &CalcitTypeAnnotation,
  stack: &CallStackList,
) -> Result<Option<Arc<CalcitTypeAnnotation>>, CalcitErr> {
  let CalcitTypeAnnotation::Fn(signature) = schema else {
    return Ok(None);
  };
  let Some(target) = &signature.guard else { return Ok(None) };
  let bundled_guard = ns == calcit::CORE_NS && bundled_predicate_guards().get(def) == Some(target);
  if bundled_guard && program::has_bundled_core_source() {
    return Ok(Some(target.clone()));
  }
  let fail = |message: &str| {
    CalcitErr::use_msg_stack_location(
      CalcitErrKind::Type,
      format!("{ns}/{def}: {message}"),
      stack,
      Some(NodeLocation::new(ns.into(), def.into(), Arc::new(vec![]))),
    )
    .with_code("E_ASSERT_TYPE_UNPROVEN")
  };
  if signature.is_async_invocation()
    || CalcitTypeAnnotation::function_form_marks_async(source)
    || CalcitTypeAnnotation::function_form_marks_async(resolved)
    || !matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Bool)
    || program::lookup_def_ffi(ns, def).is_some()
  {
    return Err(fail("a predicate guard requires a synchronous Calcit function returning Bool"));
  }
  let Calcit::List(forms) = resolved else {
    return Err(fail("a predicate guard requires a defn body"));
  };
  if !matches!(forms.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) {
    return Err(fail("a predicate guard requires a defn body"));
  }
  let Some(Calcit::List(params)) = forms.get(2) else {
    return Err(fail("a predicate guard requires a first parameter"));
  };
  let Some(Calcit::Local(parameter)) = params.first() else {
    return Err(fail("a predicate guard requires a first parameter"));
  };
  // A copied core can override an unrelated definition. Its intrinsic-only
  // guard remains valid if the resolved body still proves the bundled kind.
  let mut body = forms
    .iter()
    .skip(3)
    .filter(|form| !crate::builtins::syntax::is_function_metadata_hint(form));
  if bundled_guard && proves_core_type_of_guard(body.next(), parameter, target) && body.next().is_none() {
    return Ok(Some(target.clone()));
  }
  let target = resolve_namespace_type_refs_for_body(target.clone(), ns);
  if target.contains_type_var() || !condition_evidence::proves_guard(forms.iter().skip(3), parameter, &target) {
    return Err(fail(
      "the true result does not prove the declared type of the incoming first parameter",
    ));
  }
  Ok(Some(target))
}

fn proves_core_type_of_guard(body: Option<&Calcit>, parameter: &calcit::CalcitLocal, target: &CalcitTypeAnnotation) -> bool {
  let Some(Calcit::List(equality)) = body else { return false };
  if equality.len() != 3 || !matches!(equality.first(), Some(Calcit::Proc(CalcitProc::NativeEquals))) {
    return false;
  }
  let (Some(Calcit::List(type_of)), Some(Calcit::Tag(kind))) = (equality.get(1), equality.get(2)) else {
    return false;
  };
  matches!(kind.ref_str(), "cirru-quote" | "enum-def" | "ref" | "struct-def")
    && type_of.len() == 2
    && matches!(type_of.first(), Some(Calcit::Proc(CalcitProc::TypeOf)))
    && matches!(type_of.get(1), Some(Calcit::Local(local)) if local.idx == parameter.idx)
    && tag_annotation(kind.ref_str()).as_ref() == target
}

/// Prepare only the slot evidence used by this annotation, in its lexical scope.
/// Type relations remain read-only; source compilation happens at annotation
/// consumption sites, before any compiled-program read lock is held.
pub(super) fn ensure_annotation_slot_representatives(
  declaring_ns: &str,
  annotation: &Arc<CalcitTypeAnnotation>,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let bindings = calcit::entry_type_slots();
  if bindings.is_empty() {
    return Ok(());
  }
  let mut names = HashSet::new();
  let mut pending = vec![(declaring_ns.to_owned(), annotation.clone())];
  let mut visited_aliases = HashSet::new();
  while let Some((ns, schema)) = pending.pop() {
    find_schema_annotation::<()>(&schema, "schema", &mut |candidate, _| {
      match candidate.as_ref() {
        CalcitTypeAnnotation::TypeSlot(name) => {
          names.insert(name.clone());
        }
        CalcitTypeAnnotation::TypeRef(name, args) => {
          if let Some((alias_ns, alias_def)) = program::resolve_type_name_in_ns(&ns, name)
            && visited_aliases.insert((alias_ns.clone(), alias_def.clone()))
          {
            let target_schema = crate::calcit::type_alias_declaration(&format!("{alias_ns}/{alias_def}"))
              .map(|alias| alias.expand(&alias_ns, args))
              .unwrap_or_else(|| program::lookup_def_schema(&alias_ns, &alias_def));
            pending.push((alias_ns.to_string(), target_schema));
          }
        }
        _ => {}
      }
      None
    });
  }
  let mut names: Vec<_> = names.into_iter().collect();
  names.sort();
  for name in names {
    if let Some(binding) = bindings.get(&name)
      && let CalcitTypeAnnotation::TypeRef(path, _) = binding.as_ref()
      && let Some((ns, def)) = path.rsplit_once('/')
      && crate::snapshot::schema_annotation_is_missing(&program::lookup_def_schema(ns, def))
      && binding.resolve_to_enum().is_none()
      && binding.resolve_to_struct().is_none()
    {
      ensure_ns_def_preprocessed(ns, def, check_warnings, call_stack)?;
    }
  }
  Ok(())
}

/// Effect-feature, `:dynamic` policy, and deprecation advisories for one project definition.
fn emit_project_policy_advisories(ns: &str, def: &str, code: &Calcit, resolved_code: &Calcit) {
  for advisory in effect_features::check_definition(ns, def, resolved_code) {
    push_advisory(advisory);
  }
  for advisory in static_core::check_dynamic_boundary_policy(ns, def, code, resolved_code) {
    push_advisory(advisory);
  }
  for advisory in static_core::check_removed_try_error(ns, def, code, resolved_code) {
    push_advisory(advisory);
  }
}

fn disk_cache_eligible_def(ns: &str) -> bool {
  if calcit::is_bundled_core_ns(ns) {
    return false;
  }
  if runner::macro_metrics::is_enabled() || !runner::macro_cache::is_enabled() {
    return false;
  }
  !session::with_session(|s| {
    s.audit.source_expression_trace.borrow().is_some()
      || s.audit.resolved_source_usage_trace.borrow().is_some()
      || s.audit.proof_error_collector.borrow().is_some()
      || s.flags.in_generated_specialization.get()
      || s.flags.in_case_body_verification.get()
      || s.flags.in_let_lambda_recheck.get()
  })
}

fn current_disk_cache_policy_key(ns: &str) -> crate::disk_cache::PreprocessPolicyKey {
  let (require_assertion_proof, single_pass_proof_mode) = session::with_session(|s| {
    (
      s.audit.require_assertion_proof.get() && !skips_default_proof(ns),
      s.audit.single_pass_proof_mode.get(),
    )
  });
  crate::disk_cache::PreprocessPolicyKey {
    strict_types: is_strict_types_enabled(),
    static_core_mode: static_core_mode(),
    require_assertion_proof,
    single_pass_proof_mode,
    deny_migration_warnings: is_deny_migration_warnings_enabled(),
    active_entry_target: program::active_entry_target(),
    active_feature_policy: program::active_feature_policy_snapshot(),
    perceus_ref_safe_mode: perceus_ref_safe_mode(),
    cli_running_mode: builtins::effects::current_cli_running_mode(),
  }
}

fn ensure_ns_def_preprocessed(
  raw_ns: &str,
  raw_def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let ns = raw_ns;
  let def = raw_def;

  if !calcit::is_bundled_core_ns(ns) {
    session::with_session(|s| {
      if let Some(set) = s.audit.visited_defs_trace.borrow_mut().as_mut() {
        set.insert(format!("{ns}/{def}"));
      }
    });
  }

  let _isolated_js_guard = IsolatedJsFfiDefGuard::enter(ns, def);

  // Check references before the compiled cache: host-specific functions must
  // not escape as values into an entry with a different target.
  if program::lookup_def_ffi(ns, def)
    .as_ref()
    .is_some_and(|ffi| crate::snapshot::ffi_metadata_value(ffi, "js").is_some())
  {
    validate_js_ffi_definition_target("embedded JS FFI reference", None, ns, def, call_stack)?;
  }

  if compiled_def_is_reusable(ns, def) {
    // A definition compiled under another entry must report the same policy
    // diagnostics as a cold compile; `push_advisory` keeps repeats once.
    if ns != calcit::CORE_NS
      && should_emit_project_source_lint(ns)
      && let (Some(code), Some(compiled)) = (program::lookup_def_code(ns, def), program::lookup_compiled_def(ns, def))
    {
      emit_project_policy_advisories(ns, def, &code, &compiled.preprocessed_code);
    }
    return Ok(());
  }

  let disk_cache_policy = disk_cache_eligible_def(ns).then(|| current_disk_cache_policy_key(ns));
  if let Some(ref policy_key) = disk_cache_policy
    && let Some((payload, dep_names)) = crate::disk_cache::try_load_cached_def(ns, def, policy_key)
  {
    let schema = payload.schema.clone();
    let doc_ptr = Arc::as_ptr(&payload.doc).cast::<u8>() as usize;
    program::store_compiled_output(ns, def, payload);
    COMPILED_DEF_TARGETS
      .write()
      .expect("write compiled def targets")
      .insert((Arc::from(ns), Arc::from(def)), (doc_ptr, program::active_entry_target()));
    mark_audit_proven(ns, def);
    ensure_annotation_slot_representatives(ns, &schema, check_warnings, call_stack)?;
    let dep_result = with_preprocess_compile_guard(ns, def, || {
      for (dep_ns, dep_def) in &dep_names {
        if program::has_def_code(dep_ns, dep_def) {
          ensure_ns_def_preprocessed(dep_ns, dep_def, check_warnings, call_stack)?;
        }
      }
      Ok(())
    });
    let Some(()) = dep_result? else { return Ok(()) };
    return Ok(());
  }

  let cache_capture = disk_cache_policy.as_ref().map(|_| {
    (
      check_warnings.borrow().len(),
      advisories_len(),
      redundant_hint::sites_len(),
      program::included_files().len(),
      crate::calcit::type_annotation::declared_type_slots_len(),
    )
  });

  let _trace = PreprocessTrace::enter(ns, def);

  let result = with_preprocess_compile_guard(ns, def, || match program::lookup_def_code(ns, def) {
    Some(code) => {
      ensure_annotation_slot_representatives(ns, &program::lookup_def_schema(ns, def), check_warnings, call_stack)?;
      // Only a computed root operator needs source-shape validation. Ordinary
      // declarations and all nested function bodies retain their existing path.
      if matches!(&code, Calcit::List(items) if matches!(items.first(), Some(Calcit::List(_)))) {
        let location = Some(NodeLocation::new(ns.into(), def.into(), Arc::new(vec![])));
        let source = crate::data::cirru::calcit_to_cirru(&code).map_err(|message| {
          CalcitErr::use_msg_stack_location(CalcitErrKind::Syntax, message, call_stack, location.clone()).with_code("E_SYNTAX")
        })?;
        crate::snapshot::validate_definition_root(&source, &format!("{ns}/{def}")).map_err(|message| {
          CalcitErr::use_msg_stack_location(CalcitErrKind::Syntax, message, call_stack, location).with_code("E_SYNTAX")
        })?;
      }
      let _definition_context = DefinitionContextScope::enter(ns, def, &code);
      let _assignable_locals = AssignableLocalsScope::enter(ns, &code);
      let _definition_replay_scope = source_replay::Scope::pause_definition();
      let next_stack = call_stack.extend(ns, def, StackKind::Fn, &code, &[]);

      // Macro implementations produce source, not the runtime return evidence
      // of their expansion. Audit the expanded source in the caller's scope;
      // do not borrow or demand runtime proofs from compile-time helpers.
      let is_macro =
        matches!(&code, Calcit::List(forms) if matches!(forms.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defmacro"));
      let audit_this_def = session::with_session(|s| s.audit.require_assertion_proof.get()) && !is_macro && !skips_default_proof(ns);
      let single_pass = audit_this_def && session::with_session(|s| s.audit.single_pass_proof_mode.get());
      let advisories_before = single_pass.then(advisories_len);
      let warnings_before = check_warnings.borrow().len();

      let compile_once = |proof_enabled: bool| -> Result<Calcit, CalcitErr> {
        let mut scope_types = ScopeTypes::new();
        let context_label = format!("{ns}/{def}");
        let lowering_scope = post_lowering::Scope::enter();
        let compile = || {
          builtins::meta::with_compiling_def(ns, def, || {
            calcit::with_type_annotation_warning_context(context_label, || {
              preprocess_expr(&code, &HashSet::new(), &mut scope_types, ns, check_warnings, &next_stack)
            })
          })
        };
        let resolved_code = if proof_enabled {
          compile()?
        } else {
          with_assertion_proof_policy(false, compile)?
        };
        let lowering_evidence = lowering_scope.finish();
        if post_lowering::enabled() {
          // Rechecking must resolve short nominal references in the same namespace
          // as preprocessing, not in the caller that triggered this compilation.
          calcit::with_type_annotation_warning_context(format!("{ns}/{def}"), || {
            post_lowering::validate_definition(ns, def, &resolved_code, &check_warnings.borrow(), &lowering_evidence, &next_stack)
          })?;
        }
        check_top_level_value_schema(ns, def, &code, &resolved_code, &scope_types, &next_stack)?;
        object_safety::reject_non_object_safe_dyn_traits_in_deftype(ns, def, &code, &scope_types, &next_stack)?;
        static_core::validate_definition(ns, def, &code, &resolved_code, &scope_types, &next_stack)?;
        js_ffi::validate_js_promise_target_in_definition(ns, def, &code, &next_stack)?;
        nominal_checks::reject_cyclic_ref_types_in_definition(ns, def, &code, &resolved_code, &scope_types, &next_stack)?;
        nominal_checks::reject_non_hashable_collection_types_in_definition(ns, def, &code, &resolved_code, &next_stack)?;
        static_core::reject_local_nominal_declarations_in_definition(ns, def, &code, &resolved_code, &next_stack)?;
        Ok(resolved_code)
      };

      let (mut resolved_code, def_diverged) = if single_pass {
        let div_guard = CurrentDefDivergenceGuard::enter();
        let code_out = compile_once(true)?;
        let diverged = div_guard.finish();
        (code_out, diverged)
      } else {
        (compile_once(audit_this_def)?, false)
      };

      if def_diverged && check_warnings.borrow().len() == warnings_before {
        // Proof-mode inference diverged from ordinary compilation inside this
        // definition (e.g. `unsafe-coerce` or unannotated/Dynamic callee return
        // recovery). Re-compile only this definition in ordinary mode so
        // ordinary diagnostics are verified and the cached AST matches ordinary
        // compilation; already-compiled callees hit cache in O(1).
        if let Some(since) = advisories_before {
          rollback_body_advisories(since, ns, def);
        }
        resolved_code = compile_once(false)?;
      }
      if ns != calcit::CORE_NS && should_emit_project_source_lint(ns) {
        emit_project_policy_advisories(ns, def, &code, &resolved_code);
      }
      store_preprocessed_compiled_output(ns, def, &code, &resolved_code, &next_stack)?;
      mark_audit_proven(ns, def);

      Ok(())
    }
    None if ns.starts_with('|') || ns.starts_with('"') => Ok(()),
    None => {
      let loc = NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::from(vec![]));
      Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Var,
          format!("unknown ns/def in program: {ns}/{def}"),
          call_stack,
          Some(loc),
        )
        .with_code("E_UNKNOWN_SYMBOL"),
      )
    }
  });

  let result = match result {
    Ok(value) => value,
    Err(err) => {
      if disk_cache_policy.is_some() {
        crate::disk_cache::mark_namespace_tainted(ns);
      }
      return Err(err);
    }
  };
  let Some(()) = result else { return Ok(()) };
  if let (Some(policy_key), Some((warn_before, adv_before, hints_before, inc_before, slots_before))) =
    (disk_cache_policy, cache_capture)
  {
    let is_clean = check_warnings.borrow().len() == warn_before
      && advisories_len() == adv_before
      && redundant_hint::sites_len() == hints_before
      && program::included_files().len() == inc_before
      && crate::calcit::type_annotation::declared_type_slots_len() == slots_before;
    if !is_clean {
      crate::disk_cache::mark_namespace_tainted(ns);
    } else if let Some(compiled) = program::lookup_compiled_def(ns, def) {
      let is_project_ns = should_emit_project_source_lint(ns);
      let dep_names = program::collect_compiled_dep_names(&compiled.codegen_form);
      let deps_ok = dep_names.iter().all(|(dep_ns, dep_def)| {
        let no_synth = program::lookup_compiled_def(dep_ns, dep_def).is_none_or(|dep| dep.synthesized_impl.is_none());
        if !no_synth {
          return false;
        }
        if is_project_ns {
          crate::disk_cache::is_project_dep_covered(ns, dep_ns)
        } else {
          calcit::is_bundled_core_ns(dep_ns) || !should_emit_project_source_lint(dep_ns)
        }
      });
      if deps_ok {
        crate::disk_cache::record_compiled_def(ns, def, &policy_key, &compiled);
      }
    }
  }
  Ok(())
}

/// Check independently resolved immutable initializers before publishing their schema.
pub(super) fn check_top_level_value_schema(
  ns: &str,
  def: &str,
  source: &Calcit,
  resolved: &Calcit,
  scope_types: &ScopeTypes,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let Calcit::List(forms) = source else { return Ok(()) };
  if !matches!(forms.first(), Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "def" | "fn")) {
    return Ok(());
  }
  let declared = program::lookup_def_schema(ns, def);
  let schema_location = NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![]));
  // A misspelled name stays a symbolic reference, so it would surface only
  // as a mismatch against the initializer (#2721).
  unknown_type_names::reject_unknown_type_names(
    &format!("{ns}/{def}"),
    "schema",
    &declared,
    ns,
    call_stack,
    Some(schema_location.clone()),
  )?;
  value_type_aliases::reject_value_type_aliases(
    &format!("{ns}/{def}"),
    "schema",
    &declared,
    ns,
    call_stack,
    Some(schema_location.clone()),
  )?;
  trait_type_names::reject_trait_type_names(
    &format!("{ns}/{def}"),
    "schema",
    &declared,
    ns,
    call_stack,
    Some(schema_location.clone()),
  )?;
  object_safety::reject_non_object_safe_dyn_traits(
    &format!("{ns}/{def}"),
    "schema",
    &declared,
    ns,
    Some(scope_types),
    call_stack,
    Some(schema_location.clone()),
  )?;
  let expected = type_inference::definition_value_schema(ns, def, declared);
  // Expand `deftype` / non-constructor aliases so e.g. `deftype MaybeNumber (JsNullish Number)`
  // selects the same nil policy as an inline `JsNullish Number`, while keeping `expected`
  // intact for schema proof diagnostics.
  let nil_policy_expected = CalcitTypeAnnotation::expand_value_type_aliases(&expected);
  if matches!(forms.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "def")
    && !matches!(
      nil_policy_expected.as_ref(),
      CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Nullable(_)
    )
  {
    let nil_policy = if matches!(nil_policy_expected.as_ref(), CalcitTypeAnnotation::Dynamic) {
      defn_lowering::NilBranchPolicy::AllowNilJoinOnly
    } else {
      defn_lowering::NilBranchPolicy::RejectAll
    };
    defn_lowering::check_value_position_nil_branch(
      resolved,
      "def initializer",
      nil_policy,
      scope_types,
      ns,
      call_stack,
      Some(&schema_location),
    )?;
  }
  let Some(actual) = resolve_type_value(resolved, scope_types) else {
    return Ok(());
  };
  // Preserve the existing migration policy for open evidence; a definite
  // contradiction must never become a consumer's dispatch contract.
  let proof =
    calcit::with_type_annotation_warning_context(format!("{ns}/{def}"), || actual.prove_with_bindings(&expected, &mut HashMap::new()));
  if !matches!(proof, TypeProof::Mismatch) && !type_checking::expression_has_known_mismatch(resolved, &expected, scope_types) {
    return Ok(());
  }
  // A literal is checked against the declared shape, e.g. `[] 1 2` as `Tuple Number Number`.
  if type_checking::expression_is_proven_for(resolved, &expected, scope_types, false) {
    return Ok(());
  }
  let location = forms
    .get(2)
    .and_then(Calcit::get_location)
    .filter(|location| location.ns.as_ref() == ns && location.def.as_ref() == def)
    .unwrap_or_else(|| NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::new(vec![2])));
  // `def Alias &unit` is not a schema-alias declaration: the definition stays
  // an ordinary value that consumers may read, so its initializer must inhabit
  // the schema it publishes. Point placeholder initializers at the valid form.
  let placeholder_hint = if matches!(actual.as_ref(), CalcitTypeAnnotation::Unit) {
    "; a definition referenced as a schema type alias is still a value, so replace the `&unit` placeholder with an initializer of the declared type (for example `defn` with matching parameters for a Fn alias, or `[]` for a List alias)"
  } else {
    ""
  };
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "Value `{ns}/{def}` declares type `{}`, but its initializer has type `{}`{placeholder_hint}",
      expected.to_brief_string(),
      actual.to_brief_string()
    ),
    "E_SCHEMA_DEF_MISMATCH",
    call_stack,
    Some(location),
  ))
}

pub fn ensure_ns_def_compiled(
  raw_ns: &str,
  raw_def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  ensure_ns_def_preprocessed(raw_ns, raw_def, check_warnings, call_stack)
}

pub(super) fn lookup_callable_ns_def_for_preprocess(
  raw_ns: &str,
  raw_def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  ensure_ns_def_compiled(raw_ns, raw_def, check_warnings, call_stack)?;
  if let value @ Some(Calcit::Macro { .. } | Calcit::Fn { .. }) =
    program::resolve_compiled_executable_def(raw_ns, raw_def, call_stack).ok().flatten()
  {
    return Ok(value);
  }

  let mut target = (Arc::<str>::from(raw_ns), Arc::<str>::from(raw_def));
  let mut visited = HashSet::new();
  loop {
    if !visited.insert(target.clone()) {
      return Ok(None);
    }
    let (ns, def) = &target;
    // Follow only compiled source references. A declaration or arbitrary lazy
    // expression is not callable evidence, and checking must not execute it.
    let Some(compiled) = program::lookup_compiled_def(ns, def) else {
      return Ok(None);
    };
    let code = match &compiled.preprocessed_code {
      Calcit::Thunk(thunk) => thunk.get_code(),
      code => code,
    };
    let Calcit::Import(import) = code else {
      return Ok(None);
    };
    target = (import.ns.clone(), import.def.clone());
    ensure_ns_def_compiled(&target.0, &target.1, check_warnings, call_stack)?;
    if let value @ Some(Calcit::Fn { .. }) = program::resolve_compiled_executable_def(&target.0, &target.1, call_stack)
      .ok()
      .flatten()
    {
      return Ok(value);
    }
  }
}

pub fn compile_source_def_for_snapshot(
  ns: &str,
  def: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  // A proof audit must revisit source even when ordinary inventory compilation
  // has already warmed this definition's trusted metadata.
  if compiled_def_is_reusable(ns, def) {
    return Ok(());
  }

  ensure_annotation_slot_representatives(ns, &program::lookup_def_schema(ns, def), check_warnings, call_stack)?;
  if compiled_def_is_reusable(ns, def) {
    return Ok(());
  }

  let Some(code) = program::lookup_def_code(ns, def) else {
    let loc = NodeLocation::new(Arc::from(ns), Arc::from(def), Arc::from(vec![]));
    return Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Var,
        format!("unknown ns/def in program: {ns}/{def}"),
        call_stack,
        Some(loc),
      )
      .with_code("E_UNKNOWN_SYMBOL"),
    );
  };

  let _definition_context = DefinitionContextScope::enter(ns, def, &code);
  let _assignable_locals = AssignableLocalsScope::enter(ns, &code);
  let mut scope_types = ScopeTypes::new();
  let context_label = format!("{ns}/{def}");
  let resolved_code = builtins::meta::with_compiling_def(ns, def, || {
    calcit::with_type_annotation_warning_context(context_label, || {
      preprocess_expr(&code, &HashSet::new(), &mut scope_types, ns, check_warnings, call_stack)
    })
  })?;

  check_top_level_value_schema(ns, def, &code, &resolved_code, &scope_types, call_stack)?;
  object_safety::reject_non_object_safe_dyn_traits_in_deftype(ns, def, &code, &scope_types, call_stack)?;
  store_preprocessed_compiled_output(ns, def, &code, &resolved_code, call_stack)?;
  mark_audit_proven(ns, def);

  Ok(())
}
