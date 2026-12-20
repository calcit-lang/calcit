use super::*;

/// The long form `Option :<variant> payload…` that `Some x` / `None` stand for,
/// headed by the core `Option` definition whatever the namespace defines.
pub(super) fn core_option_shorthand_call(
  variant: &str,
  payload: &[Calcit],
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  ensure_ns_def_compiled(calcit::CORE_NS, "Option", check_warnings, call_stack)?;
  let mut items = vec![
    Calcit::Import(CalcitImport {
      ns: calcit::CORE_NS.into(),
      def: "Option".into(),
      info: Arc::new(ImportInfo::Core { at_ns: file_ns.into() }),
      def_id: Some(program::ensure_def_id(calcit::CORE_NS, "Option").0),
    }),
    Calcit::tag(variant),
  ];
  items.extend(payload.iter().cloned());
  Ok(Calcit::from(items))
}

/// Qualified core primitives resolve to their runtime identity, not the
/// source metadata placeholder. User namespaces never acquire this identity.
pub(super) fn resolved_core_proc(namespace: &str, definition: &str) -> Option<CalcitProc> {
  (namespace == calcit::CORE_NS).then(|| definition.parse().ok()).flatten()
}

pub(super) fn current_compiling_def_name(file_ns: &str) -> Arc<str> {
  builtins::meta::CURRENT_COMPILING_DEF.with(|current| {
    current
      .borrow()
      .as_deref()
      .and_then(runner::parse_ns_def)
      .filter(|(ns, _)| ns.as_ref() == file_ns)
      .map(|(_, def)| def)
      .unwrap_or_else(|| Arc::from(GENERATED_DEF))
  })
}

#[allow(clippy::rc_buffer)]
struct SymbolParts<'a> {
  expr: &'a Calcit,
  def: &'a Arc<str>,
  info: &'a Arc<CalcitSymbolInfo>,
  location: &'a Option<Arc<Vec<u16>>>,
}

pub(super) fn preprocess_symbol(
  expr: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let Calcit::Symbol {
    sym: def, info, location, ..
  } = expr
  else {
    unreachable!("preprocess_symbol requires Calcit::Symbol");
  };
  let parts = SymbolParts { expr, def, info, location };
  let resolved = match runner::parse_ns_def(def) {
    Some((ns_alias, def_part)) => resolve_qualified_symbol(&parts, ns_alias, def_part, file_ns, check_warnings, call_stack)?,
    None => resolve_unqualified_symbol(&parts, scope_defs, scope_types, file_ns, check_warnings, call_stack)?,
  };
  let symbol_location = location
    .as_ref()
    .map(|coord| NodeLocation::new(info.at_ns.to_owned(), info.at_def.to_owned(), coord.to_owned()));
  static_core::check_resolved_reference(&resolved, &info.at_ns, file_ns, &info.at_def, symbol_location.clone(), call_stack)?;
  js_ffi::require_js_string_boundary_for_resolved_reference(
    &resolved,
    symbol_location,
    file_ns,
    &info.at_def,
    check_warnings,
    call_stack,
  )?;
  Ok(resolved)
}

fn resolve_qualified_symbol(
  parts: &SymbolParts<'_>,
  ns_alias: Arc<str>,
  def_part: Arc<str>,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let SymbolParts { expr, def, info, location } = *parts;
  if ns_alias.as_ref() == calcit::CORE_NS
    && let Some(err) = removed_surface_syntax_error(
      def_part.as_ref(),
      if info.at_ns.is_empty() { file_ns } else { info.at_ns.as_ref() },
      expr,
      call_stack,
    )
  {
    Err(err)
  } else if &*ns_alias == "js" {
    let js_loc = location
      .as_ref()
      .map(|coord| NodeLocation::new(info.at_ns.to_owned(), info.at_def.to_owned(), coord.to_owned()));
    static_core::check_resolved_reference(
      &Calcit::RawCode(RawCodeType::Js, def_part.clone()),
      &info.at_ns,
      file_ns,
      &info.at_def,
      js_loc.clone(),
      call_stack,
    )?;
    require_js_ffi_feature(
      &format!("raw JavaScript global `js/{def_part}`"),
      js_loc,
      &info.at_ns,
      &info.at_def,
      check_warnings,
      call_stack,
    )?;
    Ok(Calcit::RawCode(RawCodeType::Js, def_part))
  } else if ns_alias.as_ref() == crate::ffi_boundary::JS_FFI_NS {
    resolve_js_ffi_namespace_symbol(parts, def_part, file_ns, check_warnings, call_stack)
  } else if is_registered_proc(def) {
    // registered proc with namespace-qualified name (e.g. "calcit.cli/list-ns")
    // must precede has_def_code: calcit.cli/* also exist in core as metadata stubs
    Ok(Calcit::Registered(def.to_owned()))
  } else if let Some(target_ns) = program::lookup_ns_target_in_import(&info.at_ns, &ns_alias) {
    if target_ns.as_ref() == crate::ffi_boundary::JS_FFI_NS {
      return resolve_js_ffi_namespace_symbol(parts, def_part, file_ns, check_warnings, call_stack);
    }
    if target_ns.as_ref() == calcit::CORE_NS
      && let Some(err) = removed_surface_syntax_error(
        def_part.as_ref(),
        if info.at_ns.is_empty() { file_ns } else { info.at_ns.as_ref() },
        expr,
        call_stack,
      )
    {
      return Err(err);
    }
    if target_ns.as_ref() == calcit::CORE_NS && static_core::static_core_mode() && is_js_syntax_procs(&def_part) {
      let js_loc = location
        .as_ref()
        .map(|coord| NodeLocation::new(info.at_ns.to_owned(), info.at_def.to_owned(), coord.to_owned()));
      static_core::check_js_syntax_proc(&def_part, file_ns, &info.at_def, js_loc, call_stack)?;
    }
    if warn_on_retired_core_import(&target_ns, &def_part, expr, check_warnings) {
      return Ok(expr.clone());
    }
    if let Some(proc) = resolved_core_proc(&target_ns, &def_part) {
      Ok(Calcit::Proc(proc))
    } else {
      // make sure the target is preprocessed
      ensure_ns_def_compiled(&target_ns, &def_part, check_warnings, call_stack)?;

      let form = Calcit::Import(CalcitImport {
        ns: target_ns.to_owned(),
        def: def_part.to_owned(),
        info: Arc::new(ImportInfo::NsAs {
          alias: ns_alias.to_owned(),
          at_def: info.at_def.to_owned(),
          at_ns: ns_alias,
        }),
        def_id: Some(program::ensure_def_id(&target_ns, &def_part).0),
      });
      Ok(retain_resolved_source_usage(form, expr, call_stack))
    }
  } else if program::has_def_code(&ns_alias, &def_part) {
    // refer to namespace/def directly for some usages
    if let Some(proc) = resolved_core_proc(&ns_alias, &def_part) {
      Ok(Calcit::Proc(proc))
    } else {
      // make sure the target is preprocessed
      ensure_ns_def_compiled(&ns_alias, &def_part, check_warnings, call_stack)?;

      let form = Calcit::Import(CalcitImport {
        ns: ns_alias.to_owned(),
        def: def_part.to_owned(),
        info: Arc::new(ImportInfo::NsReferDef {
          at_ns: info.at_ns.to_owned(),
          at_def: info.at_def.to_owned(),
        }),
        def_id: Some(program::ensure_def_id(&ns_alias, &def_part).0),
      });

      Ok(retain_resolved_source_usage(form, expr, call_stack))
    }
  } else if ns_alias.as_ref() == calcit::CORE_NS
    && static_core::static_core_mode()
    && !is_core_or_replay_ns(file_ns)
    && is_js_syntax_procs(&def_part)
  {
    let js_loc = location
      .as_ref()
      .map(|coord| NodeLocation::new(info.at_ns.to_owned(), info.at_def.to_owned(), coord.to_owned()));
    static_core::check_js_syntax_proc(&def_part, file_ns, &info.at_def, js_loc, call_stack)?;
    Ok(expr.to_owned())
  } else if warn_on_retired_core_import(&ns_alias, &def_part, expr, check_warnings) {
    Ok(expr.clone())
  } else {
    Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Var,
        format!("unknown ns target: {def}"),
        call_stack,
        expr.get_location(),
      )
      .with_code("E_UNKNOWN_SYMBOL"),
    )
  }
}

fn resolve_js_ffi_namespace_symbol(
  parts: &SymbolParts<'_>,
  def_part: Arc<str>,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let SymbolParts { expr, def, info, location } = *parts;
  if is_js_syntax_procs(&def_part) {
    let js_loc = location
      .as_ref()
      .map(|coord| NodeLocation::new(info.at_ns.to_owned(), info.at_def.to_owned(), coord.to_owned()));
    static_core::check_js_syntax_proc(&def_part, file_ns, &info.at_def, js_loc.clone(), call_stack)?;
    let non_js_target = matches!(
      program::active_entry_target(),
      Some(crate::snapshot::SnapshotTarget::Native | crate::snapshot::SnapshotTarget::Wasm)
    );
    if !non_js_target || file_ns == calcit::CORE_NS {
      require_js_ffi_feature(
        &format!("JavaScript syntax `calcit.js/{def_part}`"),
        js_loc,
        &info.at_ns,
        &info.at_def,
        check_warnings,
        call_stack,
      )?;
      Ok(Calcit::Symbol {
        sym: def_part,
        info: info.to_owned(),
        location: location.to_owned(),
      })
    } else {
      Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Var,
          format!("JavaScript FFI helper `calcit.js/{def_part}` is only available on JS targets (`:browser` / `:node`)"),
          call_stack,
          expr.get_location(),
        )
        .with_code("E_TARGET_MISMATCH"),
      )
    }
  } else {
    Err(
      CalcitErr::use_msg_stack_location(
        CalcitErrKind::Var,
        format!("unknown JS FFI helper `{def}` in namespace `calcit.js`"),
        call_stack,
        expr.get_location(),
      )
      .with_code("E_UNKNOWN_SYMBOL"),
    )
  }
}

fn resolve_unqualified_symbol(
  parts: &SymbolParts<'_>,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let SymbolParts { expr, def, info, location } = *parts;
  let def_ns = &info.at_ns;
  let at_def = &info.at_def;
  // `todo!` is a compiler-known completion marker, not a normal
  // callable binding. Keep it recognizable even when a local happens
  // to use the same name, so scaffold completion checks stay sound.
  if def.as_ref() == "todo!" {
    Ok(Calcit::Proc(CalcitProc::Todo))
  } else if def.as_ref() == "unreachable!" {
    Ok(Calcit::Proc(CalcitProc::Unreachable))
  } else if scope_defs.contains(def) {
    let type_info = scope_types.get(def).cloned().unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone());
    Ok(Calcit::Local(CalcitLocal {
      idx: CalcitLocal::track_sym(def),
      sym: def.to_owned(),
      info: Arc::new(CalcitSymbolInfo {
        at_ns: def_ns.to_owned(),
        at_def: at_def.to_owned(),
      }),
      location: location.to_owned(),
      type_info,
    }))
  } else if def.as_ref() == "None" && program::has_def_code(calcit::CORE_NS, "None") {
    // `None` is the shorthand of `Option :none` (#2652). Lower it to the
    // long form so expected-type inference treats both the same.
    let call = core_option_shorthand_call("none", &[], file_ns, check_warnings, call_stack)?;
    preprocess_expr(&call, scope_defs, scope_types, file_ns, check_warnings, call_stack)
  } else if CalcitSyntax::is_valid(def) {
    Ok(Calcit::Syntax(
      def.parse().map_err(|e: ParseError| {
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Syntax,
          def.to_string() + " " + &e.to_string(),
          call_stack,
          expr.get_location(),
        )
        .with_code("E_SYNTAX")
      })?,
      def_ns.to_owned(),
    ))
  } else if *def == info.at_def {
    // call function from same file
    // make sure the target is preprocessed
    ensure_ns_def_compiled(def_ns, def, check_warnings, call_stack)?;

    let form = Calcit::Import(CalcitImport {
      ns: def_ns.to_owned(),
      def: def.to_owned(),
      info: Arc::new(ImportInfo::SameFile {
        at_def: info.at_def.to_owned(),
      }),
      def_id: Some(program::ensure_def_id(def_ns, def).0),
    });
    Ok(retain_resolved_source_usage(form, expr, call_stack))
  } else if let Some(p) = CalcitProc::parse_source_proc(def) {
    warn_on_invalid_builtin_import(
      p,
      def_ns,
      || NodeLocation::new(def_ns.to_owned(), at_def.to_owned(), location.to_owned().unwrap_or_default()),
      check_warnings,
    );
    Ok(Calcit::Proc(p))
  } else if program::has_def_code(calcit::CORE_NS, def) {
    // make sure the target is preprocessed
    ensure_ns_def_compiled(calcit::CORE_NS, def, check_warnings, call_stack)?;

    let form = Calcit::Import(CalcitImport {
      ns: calcit::CORE_NS.into(),
      def: def.to_owned(),
      info: Arc::new(ImportInfo::Core { at_ns: file_ns.into() }),
      def_id: Some(program::ensure_def_id(calcit::CORE_NS, def).0),
    });
    Ok(retain_resolved_source_usage(form, expr, call_stack))
  } else if program::has_def_code(def_ns, def) {
    // make sure the target is preprocessed
    ensure_ns_def_compiled(def_ns, def, check_warnings, call_stack)?;

    let form = Calcit::Import(CalcitImport {
      ns: def_ns.to_owned(),
      def: def.to_owned(),
      info: Arc::new(if &**def_ns == file_ns {
        ImportInfo::SameFile {
          at_def: info.at_def.to_owned(),
        }
      } else {
        ImportInfo::NsReferDef {
          at_ns: file_ns.into(),
          at_def: at_def.to_owned(),
        }
      }),
      def_id: Some(program::ensure_def_id(def_ns, def).0),
    });
    Ok(retain_resolved_source_usage(form, expr, call_stack))
  } else if is_registered_proc(def) {
    Ok(Calcit::Registered(def.to_owned()))
  } else {
    match program::lookup_def_target_in_import(def_ns, def) {
      // referred to another namespace/def
      Some(target_ns) => {
        if target_ns.as_ref() == calcit::CORE_NS
          && let Some(err) = removed_surface_syntax_error(
            def.as_ref(),
            if def_ns.is_empty() { file_ns } else { def_ns.as_ref() },
            expr,
            call_stack,
          )
        {
          return Err(err);
        }
        if warn_on_retired_core_import(&target_ns, def, expr, check_warnings) {
          return Ok(expr.clone());
        }
        // effect
        // TODO js syntax to handle in future

        // make sure the target is preprocessed
        ensure_ns_def_compiled(&target_ns, def, check_warnings, call_stack)?;

        let form = Calcit::Import(CalcitImport {
          ns: target_ns.to_owned(),
          def: def.to_owned(),
          info: Arc::new(ImportInfo::NsReferDef {
            at_ns: def_ns.to_owned(),
            at_def: at_def.to_owned(),
          }),
          def_id: Some(program::ensure_def_id(&target_ns, def).0),
        });
        Ok(retain_resolved_source_usage(form, expr, call_stack))
      }
      None if static_core::static_core_mode() && is_js_syntax_procs(def) => {
        let js_loc = location
          .as_ref()
          .map(|coord| NodeLocation::new(def_ns.to_owned(), at_def.to_owned(), coord.to_owned()));
        static_core::check_js_syntax_proc(def, file_ns, at_def, js_loc.clone(), call_stack)?;
        require_js_ffi_feature(
          &format!("JavaScript syntax `{def}`"),
          js_loc,
          def_ns,
          at_def,
          check_warnings,
          call_stack,
        )?;
        Ok(expr.to_owned())
      }
      None => {
        let from_default = program::lookup_default_target_in_import(def_ns, def);
        if let Some(target_ns) = from_default {
          Ok(retain_resolved_source_usage(
            Calcit::Import(CalcitImport {
              ns: target_ns,
              def: Arc::from("default"),
              info: Arc::new(ImportInfo::JsDefault {
                alias: def.to_owned(),
                at_ns: file_ns.into(),
                at_def: at_def.to_owned(),
              }),
              def_id: None,
            }),
            expr,
            call_stack,
          ))
        } else {
          let mut names: Vec<Arc<str>> = Vec::with_capacity(scope_defs.len());
          for def in scope_defs {
            names.push(def.to_owned());
          }
          names.sort_unstable();
          let node_location = NodeLocation::new(def_ns.to_owned(), at_def.to_owned(), location.to_owned().unwrap_or_default());
          if let Some(err) = removed_surface_syntax_error(
            def.as_ref(),
            if def_ns.is_empty() { file_ns } else { def_ns.as_ref() },
            expr,
            call_stack,
          ) {
            return Err(err);
          } else if let Some(migration) = removed_data_api_migration(def) {
            gen_check_warning_with_location_code(
              format!(
                "[Error] `{def}` was removed by the struct/enum data-model migration; use `{}`",
                migration.guidance
              ),
              "E_REMOVED_DATA_API",
              node_location,
              check_warnings,
            );
          } else {
            let mut code = "E_UNKNOWN_SYMBOL";
            let mut message = format!("[Error] unknown `{def}` in {def_ns}/{at_def}, locals {{{}}}", names.join(" "));
            if let Some((version, migration)) = retired_core_function_migration(def) {
              message.push_str(&format!("; `{def}` was removed from calcit.core in {version}, {migration}"));
              code = "E_REMOVED_CORE_FUNCTION";
            } else if let Some(js_msg) = retired_js_syntax_proc_message(def) {
              message.push_str(&format!("; {js_msg}"));
              code = "E_REMOVED_CORE_FUNCTION";
            }
            gen_check_warning_with_location_code(message, code, node_location, check_warnings);
          }
          Ok(expr.to_owned())
        }
      }
    }
  }
}
