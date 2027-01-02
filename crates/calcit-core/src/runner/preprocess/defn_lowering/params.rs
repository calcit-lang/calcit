//! Parameter parsing, scope binding, macro contract types, and annotation validation for `defn` lowering.

use super::super::*;

/// Maps a source-facing macro contract to the runtime type visible inside the macro body.
pub(in super::super) fn macro_contract_body_type(contract: &MacroSyntaxType) -> Arc<CalcitTypeAnnotation> {
  match contract {
    MacroSyntaxType::SyntaxSymbol => Arc::new(CalcitTypeAnnotation::Symbol),
    MacroSyntaxType::SyntaxList => Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(
      MacroSyntaxType::Syntax,
    ))))),
    MacroSyntaxType::Syntax | MacroSyntaxType::Expr(_) => Arc::new(CalcitTypeAnnotation::Syntax(Arc::new(contract.clone()))),
  }
}

/// Builds body parameter types in required, optional, and rest binding order.
pub(in super::super) fn strict_macro_body_parameter_types(signature: &MacroSignature) -> Vec<Arc<CalcitTypeAnnotation>> {
  let required_types = signature.required_inputs.iter().map(macro_contract_body_type);
  let optional_types = signature.optional_inputs.iter().map(|_| calcit::DYNAMIC_TYPE.clone());
  let rest_type = signature
    .rest_input
    .iter()
    .map(|contract| Arc::new(CalcitTypeAnnotation::List(macro_contract_body_type(contract))));
  required_types.chain(optional_types).chain(rest_type).collect()
}

/// Validate type names, aliases, trait positions, and `dyn` object safety on a type annotation.
pub(in super::super) fn validate_annotation_types(
  owner: &str,
  position: &str,
  annotation: &Arc<CalcitTypeAnnotation>,
  file_ns: &str,
  scope_types: &ScopeTypes,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  unknown_type_names::reject_unknown_type_names(owner, position, annotation, file_ns, call_stack, location.clone())?;
  value_type_aliases::reject_value_type_aliases(owner, position, annotation, file_ns, call_stack, location.clone())?;
  trait_type_names::reject_trait_type_names(owner, position, annotation, file_ns, call_stack, location.clone())?;
  union_types::validate_external_union_annotations(owner, annotation, file_ns, call_stack, location.clone())?;
  object_safety::reject_non_object_safe_dyn_traits(owner, position, annotation, file_ns, Some(scope_types), call_stack, location)
}

pub(in super::super) fn has_valid_wasm_import_body(args: &CalcitList) -> bool {
  matches!(
    (args.get(2), args.get(3), args.get(4)),
    (Some(Calcit::Str(_)), Some(Calcit::Str(_)), None)
  )
}

/// Warn if a local binding shadows a proc, syntax form, or `calcit.core` definition.
pub(in super::super) fn check_symbol(
  sym: &str,
  args: &CalcitList,
  location: NodeLocation,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  if is_proc_name(sym) || CalcitSyntax::is_valid(sym) || program::has_def_code(calcit::CORE_NS, sym) {
    gen_check_warning_with_location_code(
      format!("[Error] local binding `{sym}` shadowed `calcit.core/{sym}`, with {args}"),
      "E_PREPROCESS",
      location,
      check_warnings,
    );
  }
}

/// Returns `true` when `items` is a list/map destructuring parameter pattern (`([] ...)` or `({} ...)`).
fn is_destructuring_param_list(items: &CalcitList) -> bool {
  matches!(
    items.first(),
    Some(Calcit::Symbol { sym, .. }) if matches!(sym.as_ref(), "[]" | "{}")
  ) || matches!(items.first(), Some(Calcit::Proc(CalcitProc::List | CalcitProc::NativeMap)))
}

/// Desugar `defn` parameter destructuring (`([] a b & rest)` / `({} x y)`) into
/// fresh positional parameter symbols plus an entry `calcit.core/let` destructuring
/// wrapper around the body. Returns `Ok(None)` immediately on the fast path when no
/// parameter uses a destructuring pattern.
pub(super) fn desugar_destructured_defn_args(
  head: &CalcitSyntax,
  args: &CalcitList,
  ctx: &PreprocessContext,
) -> Result<Option<CalcitList>, CalcitErr> {
  if !matches!(head, CalcitSyntax::Defn) {
    return Ok(None);
  }
  let (Some(def_name), Some(Calcit::List(ys))) = (args.first(), args.get(1)) else {
    return Ok(None);
  };
  if !ys.iter().any(|y| matches!(y, Calcit::List(_))) {
    return Ok(None);
  }

  let mut new_ys: Vec<Calcit> = Vec::with_capacity(ys.len());
  let mut destruct_pairs: Vec<Calcit> = vec![];
  for y in ys.iter() {
    match y {
      Calcit::List(pat_items) => {
        if !is_destructuring_param_list(pat_items) {
          return Err(
            CalcitErr::use_msg_stack_location(
              CalcitErrKind::Type,
              format!("expected defn destructuring parameter to start with `[]` or `{{}}`, got: {y}"),
              ctx.call_stack,
              y.get_location(),
            )
            .with_code("E_SYNTAX"),
          );
        }
        let fresh = generated_path_symbol("defn_p", ctx.file_ns, ctx.call_stack)?;
        new_ys.push(fresh.clone());
        destruct_pairs.push(Calcit::from(CalcitList::from(&[y.to_owned(), fresh])));
      }
      _ => new_ys.push(y.to_owned()),
    }
  }

  let mut desugared: Vec<Calcit> = Vec::with_capacity(args.len() + 1);
  desugared.push(def_name.to_owned());
  desugared.push(Calcit::from(CalcitList::Vector(new_ys)));

  let mut body_forms: Vec<Calcit> = vec![];
  let mut in_leading_hints = true;
  for form in args.iter().skip(2) {
    if in_leading_hints && is_source_hint_form(form) {
      desugared.push(form.to_owned());
    } else {
      in_leading_hints = false;
      body_forms.push(form.to_owned());
    }
  }

  let mut let_args: Vec<Calcit> = Vec::with_capacity(1 + body_forms.len().max(1));
  let_args.push(Calcit::from(CalcitList::Vector(destruct_pairs)));
  if body_forms.is_empty() {
    let_args.push(core_import("&unit", ctx.file_ns));
  } else {
    let_args.extend(body_forms);
  }
  desugared.push(generated_core_call("let", let_args, ctx.file_ns));

  Ok(Some(CalcitList::Vector(desugared)))
}

/// Result of parsing a `defn` / `defmacro` parameter list into lexical locals.
pub(super) struct ParsedDefnParams {
  pub(super) zs: Vec<Calcit>,
  pub(super) param_symbols: Vec<Arc<str>>,
  pub(super) has_marked_args: bool,
  pub(super) body_defs: HashSet<Arc<str>>,
  pub(super) body_types: ScopeTypes,
}

/// Parse parameter list `ys`, rejecting legacy `?` optional syntax and tracking
/// marked arguments, local shadowing warnings, and initial parameter scopes.
pub(super) fn parse_defn_params(
  head: &CalcitSyntax,
  def_name: &str,
  args: &CalcitList,
  ys: &CalcitList,
  definition_location: &NodeLocation,
  ctx: &PreprocessContext,
) -> Result<ParsedDefnParams, CalcitErr> {
  if ys
    .iter()
    .any(|arg| matches!(arg, Calcit::Symbol { sym, .. } if sym.as_ref() == "?"))
  {
    return Err(CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      "legacy `?` optional parameter syntax was removed in 0.48.0; remove `?`, declare trailing parameters as Option<T>, and omit trailing arguments or pass `Option :some value` / `Option :none` explicitly",
      "E_LEGACY_SYNTAX",
      ctx.call_stack,
      find_preferred_macro_location(ctx.call_stack).or_else(|| Some(definition_location.clone())),
    ));
  }

  let mut body_defs: HashSet<Arc<str>> = ctx.scope_defs.to_owned();
  let mut body_types: ScopeTypes = ctx.scope_types.clone();
  let mut param_symbols: Vec<Arc<str>> = vec![];
  let mut has_marked_args = false; // Track if function has & markers
  let mut zs = vec![];

  ys.traverse_result(&mut |y| {
    match y {
      Calcit::Syntax(CalcitSyntax::ArgSpread, _)
      | Calcit::Syntax(CalcitSyntax::MacroInterpolate, _)
      | Calcit::Syntax(CalcitSyntax::MacroInterpolateSpread, _) => {
        has_marked_args = true; // Mark that this function has special args
        if matches!(head, CalcitSyntax::Defn) && matches!(y, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
          let variadic_location = find_preferred_macro_location(ctx.call_stack).or_else(|| Some(definition_location.clone()));
          note_removed_user_variadic_defn(def_name, variadic_location, ctx.file_ns);
        }
        zs.push(y.to_owned());
        Ok(())
      }
      Calcit::Symbol {
        sym,
        info,
        location: arg_location,
        ..
      } => {
        param_symbols.push(sym.to_owned());
        let loc = NodeLocation::new(
          info.at_ns.to_owned(),
          info.at_def.to_owned(),
          arg_location.to_owned().unwrap_or_default(),
        );
        check_symbol(sym, args, loc, ctx.check_warnings);
        body_types.shadow_parameter(sym);
        let s = Calcit::Local(CalcitLocal {
          idx: CalcitLocal::track_sym(sym),
          sym: sym.to_owned(),
          info: Arc::new(CalcitSymbolInfo {
            at_ns: info.at_ns.to_owned(),
            at_def: info.at_def.to_owned(),
          }),
          location: arg_location.to_owned(),
          type_info: crate::calcit::DYNAMIC_TYPE.clone(),
        });
        // println!("created local: {:?}", s);
        zs.push(s);

        // track local in scope
        body_defs.insert(sym.to_owned());
        Ok(())
      }
      // Compiler-generated rewrites may reprocess a callback that has
      // already passed through this function once. Preserve its typed
      // Local parameter nodes so the second pass is idempotent instead of
      // rejecting valid generated code as non-source syntax.
      Calcit::Local(local) => {
        param_symbols.push(local.sym.clone());
        body_defs.insert(local.sym.clone());
        body_types.shadow_parameter(&local.sym);
        if !matches!(local.type_info.as_ref(), CalcitTypeAnnotation::Dynamic) {
          body_types.bind_parameter(local.sym.clone(), local.type_info.clone());
        }
        zs.push(Calcit::Local(local.clone()));
        Ok(())
      }
      _ => Err(
        CalcitErr::use_msg_stack_location(
          CalcitErrKind::Type,
          format!("expected defn args to be symbols, got: {y}"),
          ctx.call_stack,
          y.get_location(),
        )
        .with_code("E_SYNTAX"),
      ),
    }
  })?;

  Ok(ParsedDefnParams {
    zs,
    param_symbols,
    has_marked_args,
    body_defs,
    body_types,
  })
}

/// Bind `fn_annot` parameter and rest types into `body_types`, updating parameter nodes in `zs`
/// and returning the resulting `recur` parameter types.
pub(super) fn bind_fn_parameters_in_scope(
  fn_annot: Option<&CalcitFnTypeAnnotation>,
  param_symbols: &[Arc<str>],
  zs: &mut [Calcit],
  body_types: &mut ScopeTypes,
  file_ns: &str,
) -> Vec<Arc<CalcitTypeAnnotation>> {
  if let Some(fn_annot) = fn_annot {
    let parameter_types = fn_annot
      .arg_types
      .iter()
      .enumerate()
      .map(|(idx, arg_type)| {
        let positional = unwrap_named_body_parameter_type(arg_type.clone(), param_symbols.get(idx));
        let local = resolve_local_type_refs_for_body(positional, body_types);
        resolve_namespace_type_refs_for_body(local, file_ns)
      })
      .chain(fn_annot.rest_type.iter().map(|rest_type| {
        let local = resolve_local_type_refs_for_body(rest_type.clone(), body_types);
        // A rest contract describes each trailing call argument, while the
        // source-level rest binding receives the collected arguments as a
        // List. Keep Variadic in the callable schema, not in the body.
        Arc::new(CalcitTypeAnnotation::List(resolve_namespace_type_refs_for_body(local, file_ns)))
      }))
      .collect::<Vec<_>>();
    for (param_sym, arg_type) in param_symbols.iter().zip(parameter_types) {
      // An explicit open parameter is part of the callable contract. Body
      // usage cannot silently replace it with the capability it needs.
      // Predicates may still narrow that parameter in their success branch.
      body_types.bind_parameter(param_sym.to_owned(), arg_type);
    }
  }
  // Keep the parameter nodes themselves typed as well, so expression-level inspection at the
  // declaration path reports the same annotation as references in the body.
  for param in zs.iter_mut() {
    if let Calcit::Local(local) = param
      && let Some(type_info) = body_types.get(&local.sym)
    {
      local.type_info = type_info.clone();
    }
    record_generic_source_local(param, body_types);
  }
  param_symbols
    .iter()
    .map(|symbol| body_types.get(symbol).cloned().unwrap_or_else(|| calcit::DYNAMIC_TYPE.clone()))
    .collect()
}

/// Refine inferred empty-slot parameter types on an unhinted local callback via `recursive_inputs::solve`.
#[allow(clippy::too_many_arguments)]
pub(super) fn solve_recursive_callback_inputs(
  args: &CalcitList,
  param_symbols: &[Arc<str>],
  zs: &mut [Calcit],
  xs: &mut FingerVec<Calcit>,
  body_defs: &HashSet<Arc<str>>,
  body_types: &mut ScopeTypes,
  effective_fn_schema: &mut Option<Arc<CalcitFnTypeAnnotation>>,
  recur_param_types: &mut Vec<Arc<CalcitTypeAnnotation>>,
  ctx: &PreprocessContext,
) -> Result<(), CalcitErr> {
  let parameters = recursive_inputs::solve(
    args,
    param_symbols,
    recur_param_types,
    PreprocessContext::new(body_defs, body_types, ctx.file_ns, ctx.check_warnings, ctx.call_stack),
  )?;
  for (symbol, annotation) in param_symbols.iter().zip(&parameters) {
    body_types.bind_parameter(symbol.clone(), annotation.clone());
  }
  for parameter in zs.iter_mut() {
    if let Calcit::Local(local) = parameter
      && let Some(annotation) = body_types.get(&local.sym)
    {
      local.type_info = annotation.clone();
    }
  }
  let mut forms = xs.to_vec();
  forms[2] = Calcit::from(zs.to_vec());
  *xs = FingerVec::from(forms);
  if let Some(signature) = effective_fn_schema.as_ref() {
    let mut inferred = signature.as_ref().clone();
    inferred.arg_types.clone_from(&parameters);
    *effective_fn_schema = Some(Arc::new(inferred));
  }
  *recur_param_types = parameters;
  Ok(())
}

/// Enter lexical feature and open-reason scopes for the current function body.
pub(super) fn enter_defn_feature_scopes(
  def_schema: &CalcitTypeAnnotation,
  effective_fn_schema: Option<&Arc<CalcitFnTypeAnnotation>>,
  source_top_level_definition: bool,
  generated_by_macro: bool,
) -> (Option<Arc<HashSet<EdnTag>>>, FunctionFeaturesScope, FunctionOpenReasonScope) {
  // Set current function features for FFI permission checks during body preprocessing.
  // Save previous state for restoration after the function body is processed.
  let prev_features = session::with_session(|s| {
    let mut guard = s.lexical.current_fn_features.borrow_mut();
    let old = guard.take();
    let mut current = match def_schema {
      CalcitTypeAnnotation::Macro(signature) => Some(signature.features.clone()),
      _ => effective_fn_schema.map(|fn_annot| fn_annot.features.clone()),
    };
    // Capability inheritance is lexical, not a strict-typing feature: a
    // macro-generated or nested callback definition body executes in the
    // enclosing function's lexical capability scope (such as `:js-ffi`) in
    // every mode. Propagating effect features (`:state` / `:io`) and `:pass`
    // are tracked separately by `effect_features` and are not inherited into
    // nested `defn` scopes.
    if (!source_top_level_definition || generated_by_macro)
      && let Some(parent) = old.as_ref()
    {
      let inherited_parent = parent
        .iter()
        .filter(|feature| generated_by_macro || !matches!(feature.ref_str(), "state" | "io" | crate::calcit::PASS_EFFECTS_FEATURE));
      current = Some(match current {
        Some(features) => Arc::new(features.iter().chain(inherited_parent).cloned().collect()),
        None => Arc::new(inherited_parent.cloned().collect()),
      });
    }
    // Async changes invocation semantics; it is not an inheritable permission.
    // Preserve real capabilities without marking nested callbacks as async.
    *guard = current.map(lexical_function_features);
    old
  });
  let feature_scope = FunctionFeaturesScope {
    previous: prev_features.clone(),
  };
  let prev_open_reason = session::with_session(|s| {
    let mut guard = s.lexical.current_fn_open_reason.borrow_mut();
    let old = guard.take();
    let own = effective_fn_schema.and_then(|fn_annot| fn_annot.open_reason.0);
    *guard = if !source_top_level_definition || generated_by_macro {
      own.or(old)
    } else {
      own
    };
    old
  });
  let open_reason_scope = FunctionOpenReasonScope {
    previous: prev_open_reason,
  };
  (prev_features, feature_scope, open_reason_scope)
}
