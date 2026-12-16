use super::*;

fn literal_invocation_args(form: &Calcit, scope_defs: &HashSet<Arc<str>>) -> Option<CalcitList> {
  if matches!(form, Calcit::List(items) if matches!(items.first(), Some(Calcit::Symbol { sym, .. }) if scope_defs.contains(sym))) {
    return None;
  }
  let items = extract_literal_list_items(form)?;
  if items.iter().any(|item| {
    matches!(item, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) || matches!(item, Calcit::Symbol { sym, .. } if sym.as_ref() == "&")
  }) {
    return None;
  }
  Some(CalcitList::from(items.into_iter().cloned().collect::<Vec<_>>().as_slice()))
}

fn has_bound_generic_callback_input(
  annotation: &CalcitTypeAnnotation,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> bool {
  if bindings.is_empty() {
    return false;
  }
  annotation.any_component(|part| {
    part.resolve_to_nonoptional_fn().is_some_and(|signature| {
      signature.arg_types.iter().chain(signature.rest_type.iter()).any(|input| {
        crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(input))
          .iter()
          .any(|name| bindings.contains_key(name))
      })
    })
  })
}

fn expand_offered_container_target(annotation: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let expanded = CalcitTypeAnnotation::expand_value_type_aliases(annotation);
  match expanded.as_ref() {
    CalcitTypeAnnotation::Nullable(inner, _) => CalcitTypeAnnotation::expand_value_type_aliases(inner),
    _ => expanded,
  }
}

fn resolve_offered_struct_hint(
  offered: Option<&Arc<CalcitTypeAnnotation>>,
) -> Option<(calcit::CalcitStructDef, Arc<CalcitTypeAnnotation>)> {
  let expanded = expand_offered_container_target(offered?);
  expanded.resolve_to_struct_with_ref().map(|(definition, _)| (definition, expanded))
}

pub(super) fn resolve_offered_map_hint(
  offered: Option<&Arc<CalcitTypeAnnotation>>,
) -> Option<(Arc<CalcitTypeAnnotation>, Arc<CalcitTypeAnnotation>)> {
  let expanded = expand_offered_container_target(offered?);
  match expanded.as_ref() {
    CalcitTypeAnnotation::Map(key, value) => Some((key.clone(), value.clone())),
    _ => None,
  }
}

pub(super) fn contextual_enum_payload_type(
  offered: Option<&Arc<CalcitTypeAnnotation>>,
  enum_def: &calcit::CalcitEnumDef,
  tag_name: &str,
  payload_index: usize,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let variant = enum_def.find_variant_by_name(tag_name)?;
  let payload = variant.payload_types().get(payload_index)?.clone();
  let mut expected = type_inference::resolve_enum_payload_type(enum_def, payload);
  if expected.contains_type_var()
    && let Some(offered_annotation) = offered
  {
    let expanded = expand_offered_container_target(offered_annotation);
    let offered_args = match expanded.as_ref() {
      CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => Some(args.as_slice()),
      _ => None,
    };
    if let Some((offered_def, _)) = expanded.resolve_to_enum_with_ref()
      && offered_def.same_nominal_definition(enum_def)
      && let Some(args) = offered_args
      && args.len() == enum_def.generics().len()
    {
      let bindings = enum_def
        .generics()
        .iter()
        .cloned()
        .zip(args.iter().cloned())
        .collect::<HashMap<_, _>>();
      let substituted = expected.substitute_type_vars(&bindings);
      if !matches!(substituted.as_ref(), CalcitTypeAnnotation::Dynamic) {
        expected = substituted;
      }
    }
  }
  if !expected.contains_type_var() {
    return Some(expected);
  }
  let CalcitTypeAnnotation::Fn(signature) = expected.as_ref() else {
    return None;
  };
  let concrete_inputs = signature.arg_types.iter().all(|arg| !arg.contains_type_var())
    && signature.rest_type.as_ref().is_none_or(|rest| !rest.contains_type_var());
  concrete_inputs.then(|| {
    let mut open_result = signature.as_ref().clone();
    open_result.return_type = calcit::DYNAMIC_TYPE.clone();
    Arc::new(CalcitTypeAnnotation::Fn(Arc::new(open_result)))
  })
}

fn substitute_fn_inputs_only(
  signature: &CalcitFnTypeAnnotation,
  bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> Option<Arc<CalcitFnTypeAnnotation>> {
  let mut updated = signature.clone();
  let mut changed = false;
  for arg in &mut updated.arg_types {
    if arg.contains_type_var() {
      let next = arg.substitute_type_vars(bindings);
      if next != *arg {
        *arg = next;
        changed = true;
      }
    }
  }
  if let Some(rest) = &mut updated.rest_type
    && rest.contains_type_var()
  {
    let next = rest.substitute_type_vars(bindings);
    if next != *rest {
      *rest = next;
      changed = true;
    }
  }
  changed.then(|| Arc::new(updated))
}

/// Fill callback input types from `offered_bindings` without modifying the
/// callee's return contract, keeping strict return checks and proofs intact.
pub(super) fn offered_callback_inputs(
  bindings: Option<&HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>>,
  expected: Option<&Arc<CalcitTypeAnnotation>>,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let bindings = bindings?;
  let expected = expected?;
  if let CalcitTypeAnnotation::Fn(signature) = expected.as_ref() {
    return substitute_fn_inputs_only(signature, bindings).map(|updated| Arc::new(CalcitTypeAnnotation::Fn(updated)));
  }
  if let Some(payload) = expected.option_payload()
    && let CalcitTypeAnnotation::Fn(signature) = payload.as_ref()
    && let Some(updated) = substitute_fn_inputs_only(signature, bindings)
  {
    let inner = Arc::new(CalcitTypeAnnotation::Fn(updated));
    return Some(match expected.as_ref() {
      CalcitTypeAnnotation::Enum(def, _) => Arc::new(CalcitTypeAnnotation::Enum(def.clone(), Arc::new(vec![inner]))),
      CalcitTypeAnnotation::TypeRef(name, _) => Arc::new(CalcitTypeAnnotation::TypeRef(name.clone(), Arc::new(vec![inner]))),
      _ => return None,
    });
  }
  None
}

type TypeArgPair<'a> = (&'a [Arc<CalcitTypeAnnotation>], &'a [Arc<CalcitTypeAnnotation>]);

fn nominal_pair_args<'a>(actual: &'a Arc<CalcitTypeAnnotation>, expected: &'a Arc<CalcitTypeAnnotation>) -> Option<TypeArgPair<'a>> {
  let a = expand_offered_container_target(actual);
  let e = expand_offered_container_target(expected);
  let slice = |ann: &CalcitTypeAnnotation| match ann {
    CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
      Some(args.len())
    }
    _ => None,
  };
  let (Some(a_len), Some(e_len)) = (slice(a.as_ref()), slice(e.as_ref())) else {
    return None;
  };
  if a_len != e_len {
    return None;
  }
  let matches_nominal = if let (Some((ad, _)), Some((ed, _))) = (a.resolve_to_enum_with_ref(), e.resolve_to_enum_with_ref()) {
    ad.same_nominal_definition(&ed)
  } else if let (Some((ad, _)), Some((ed, _))) = (a.resolve_to_struct_with_ref(), e.resolve_to_struct_with_ref()) {
    ad.same_nominal_definition(&ed)
  } else if let (CalcitTypeAnnotation::TypeRef(an, _), CalcitTypeAnnotation::TypeRef(en, _)) = (a.as_ref(), e.as_ref()) {
    an.trim_start_matches('\'') == en.trim_start_matches('\'')
  } else {
    false
  };
  if !matches_nominal {
    return None;
  }
  let raw_args = |ann: &'a CalcitTypeAnnotation| -> Option<&'a [Arc<CalcitTypeAnnotation>]> {
    match ann {
      CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => {
        Some(args.as_slice())
      }
      _ => None,
    }
  };
  match (raw_args(actual.as_ref()), raw_args(expected.as_ref())) {
    (Some(aa), Some(ea)) if aa.len() == ea.len() => Some((aa, ea)),
    _ => None,
  }
}

fn stage_contextual_bindings(
  offered: &Arc<CalcitTypeAnnotation>,
  pattern: &Arc<CalcitTypeAnnotation>,
  bindings: &mut HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
) -> bool {
  match (offered.as_ref(), pattern.as_ref()) {
    (_, CalcitTypeAnnotation::TypeVar(name)) => {
      if offered.contains_type_var() || contains_dynamic_type(offered.as_ref()) {
        return true;
      }
      if let Some(prev) = bindings.get(name) {
        return prev == offered;
      }
      bindings.insert(name.clone(), offered.clone());
      true
    }
    (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(p))
    | (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(p))
    | (CalcitTypeAnnotation::Ref(a, _), CalcitTypeAnnotation::Ref(p, _))
    | (CalcitTypeAnnotation::Nullable(a, _), CalcitTypeAnnotation::Nullable(p, _)) => stage_contextual_bindings(a, p, bindings),
    (CalcitTypeAnnotation::Map(ak, av), CalcitTypeAnnotation::Map(pk, pv)) => {
      stage_contextual_bindings(ak, pk, bindings) && stage_contextual_bindings(av, pv, bindings)
    }
    (CalcitTypeAnnotation::Tuple(aa), CalcitTypeAnnotation::Tuple(pa)) if aa.len() == pa.len() => {
      aa.iter().zip(pa.iter()).all(|(a, p)| stage_contextual_bindings(a, p, bindings))
    }
    (CalcitTypeAnnotation::Fn(a), CalcitTypeAnnotation::Fn(p)) if a.arg_types.len() == p.arg_types.len() => {
      let rest_ok = match (&a.rest_type, &p.rest_type) {
        (Some(a_rest), Some(p_rest)) => stage_contextual_bindings(a_rest, p_rest, bindings),
        (None, None) => true,
        _ => false,
      };
      a.arg_types
        .iter()
        .zip(p.arg_types.iter())
        .all(|(a_arg, p_arg)| stage_contextual_bindings(a_arg, p_arg, bindings))
        && rest_ok
        && stage_contextual_bindings(&a.return_type, &p.return_type, bindings)
    }
    _ => {
      if let Some((aa, pa)) = nominal_pair_args(offered, pattern) {
        aa.iter().zip(pa.iter()).all(|(a, p)| stage_contextual_bindings(a, p, bindings))
      } else {
        offered == pattern || !pattern.contains_type_var()
      }
    }
  }
}

fn contextual_offered_result_bindings(
  offered: Option<&Arc<CalcitTypeAnnotation>>,
  pattern: &Arc<CalcitTypeAnnotation>,
) -> Option<HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>> {
  let offered = offered?;
  if !pattern.contains_type_var() {
    return None;
  }
  if let Some(bindings) = offered_result_bindings(Some(offered), pattern) {
    return Some(bindings);
  }
  let mut staged = HashMap::new();
  (stage_contextual_bindings(offered, pattern, &mut staged) && !staged.is_empty()).then_some(staged)
}

/// Include generics shared between wrapped callback parameters (`Option<Fn>`,
/// `List<Fn>`, `Map<K, Fn>`, `Result<Fn, E>`) and later ordinary arguments.
fn pregathered_call_generics(
  generics: &[Arc<str>],
  arguments: &[Arc<CalcitTypeAnnotation>],
  rest: Option<&Arc<CalcitTypeAnnotation>>,
) -> HashSet<Arc<str>> {
  let mut pregathered = pregathered_callback_generics(generics, arguments, rest);
  let names = |annotation: &Arc<CalcitTypeAnnotation>| {
    crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(annotation))
      .into_iter()
      .filter(|name| generics.contains(name))
      .collect::<Vec<_>>()
  };
  let with_rest = arguments.iter().chain(rest).collect::<Vec<_>>();
  for (index, argument) in with_rest.iter().enumerate() {
    if !argument.any_component(|part| part.resolve_to_nonoptional_fn().is_some()) {
      continue;
    }
    let later = with_rest
      .iter()
      .skip(index + 1)
      .filter(|later| !later.any_component(|part| part.resolve_to_nonoptional_fn().is_some()))
      .flat_map(|later| names(later))
      .collect::<HashSet<_>>();
    pregathered.extend(names(argument).into_iter().filter(|name| later.contains(name)));
  }
  pregathered
}

/// Resolve the effective parameter type at `arg_idx`, unwrapping `Variadic` and
/// falling back to `rest_type` for arguments past the fixed parameter list.
fn expected_param_type_at(
  arg_types: &[Arc<CalcitTypeAnnotation>],
  rest_type: Option<&Arc<CalcitTypeAnnotation>>,
  arg_idx: usize,
) -> Option<Arc<CalcitTypeAnnotation>> {
  let raw = arg_types.get(arg_idx).or(rest_type).or_else(|| {
    arg_types
      .last()
      .filter(|last| matches!(last.as_ref(), CalcitTypeAnnotation::Variadic(_)))
  })?;
  Some(match raw.as_ref() {
    CalcitTypeAnnotation::Variadic(inner) => inner.clone(),
    _ => raw.clone(),
  })
}

/// Returns true when an unpreprocessed expression contains a bare tag literal in
/// value position whose typing/coercion depends on an expected enum type from
/// context (e.g. `:red`, `([] :red)`, `(if c :red :blue)`, `(&let (...) :red)`).
fn expr_needs_generic_context(expr: &Calcit) -> bool {
  match expr {
    Calcit::Tag(_) => true,
    Calcit::List(items) => match items.first() {
      Some(Calcit::Symbol { sym, .. }) => match sym.as_ref() {
        "[]" | "#{}" => items.iter().skip(1).any(expr_needs_generic_context),
        "{}" => items.iter().skip(1).any(|pair| match pair {
          Calcit::List(kv) => kv.get(1).is_some_and(expr_needs_generic_context),
          _ => false,
        }),
        "&{}" => items.iter().skip(2).step_by(2).any(expr_needs_generic_context),
        "if" => items.get(2).is_some_and(expr_needs_generic_context) || items.get(3).is_some_and(expr_needs_generic_context),
        "either" | "when" => items.iter().skip(2).any(expr_needs_generic_context),
        "let" | "&let" | "do" => items.iter().last().is_some_and(expr_needs_generic_context),
        "match" | "case" => items.iter().skip(2).any(|arm| match arm {
          Calcit::List(arm_items) => arm_items.iter().last().is_some_and(expr_needs_generic_context),
          other => expr_needs_generic_context(other),
        }),
        _ => false,
      },
      Some(Calcit::Proc(CalcitProc::List | CalcitProc::Set)) => items.iter().skip(1).any(expr_needs_generic_context),
      Some(Calcit::Proc(CalcitProc::NativeMap)) => items.iter().skip(2).step_by(2).any(expr_needs_generic_context),
      Some(Calcit::Syntax(CalcitSyntax::If, _)) => {
        items.get(2).is_some_and(expr_needs_generic_context) || items.get(3).is_some_and(expr_needs_generic_context)
      }
      Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => items.iter().last().is_some_and(expr_needs_generic_context),
      _ => false,
    },
    _ => false,
  }
}

/// Order call arguments into two passes when contextual generic typing is active:
/// Pass 1 preprocesses independently typed arguments first so they establish
/// concrete type-variable bindings; Pass 2 preprocesses contextual arguments
/// (such as bare tag literals at generic positions) with those bindings already
/// resolved, regardless of operand order (#3179).
pub(super) fn compute_generic_arg_preprocess_order(
  args: &CalcitList,
  generics: &[Arc<str>],
  arg_types: &[Arc<CalcitTypeAnnotation>],
  rest_type: Option<&Arc<CalcitTypeAnnotation>>,
  pre_bindings: &HashMap<Arc<str>, Arc<CalcitTypeAnnotation>>,
  contextual_enabled: bool,
) -> (Vec<usize>, bool) {
  let default_order: Vec<usize> = (0..args.len()).collect();
  if !contextual_enabled
    || generics.is_empty()
    || args.len() < 2
    || args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  {
    return (default_order, false);
  }

  let unbound_callee_vars = |expected: &Arc<CalcitTypeAnnotation>| -> Vec<Arc<str>> {
    let substituted = expected.substitute_type_vars(pre_bindings);
    crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&substituted))
      .into_iter()
      .filter(|name| generics.contains(name))
      .collect()
  };

  let mut candidate_deferred = vec![false; args.len()];
  let mut candidate_vars: Vec<Vec<Arc<str>>> = vec![Vec::new(); args.len()];
  let mut independent_vars: HashSet<Arc<str>> = HashSet::new();

  for (idx, arg) in args.iter().enumerate() {
    let Some(expected) = expected_param_type_at(arg_types, rest_type, idx) else {
      continue;
    };
    let vars = unbound_callee_vars(&expected);
    if vars.is_empty() {
      continue;
    }
    if expr_needs_generic_context(arg) {
      candidate_deferred[idx] = true;
      candidate_vars[idx] = vars;
    } else if !expected.any_component(|part| part.resolve_to_nonoptional_fn().is_some()) {
      independent_vars.extend(vars);
    }
  }

  if independent_vars.is_empty() {
    return (default_order, false);
  }

  let mut pass1 = Vec::with_capacity(args.len());
  let mut pass2 = Vec::new();
  for idx in 0..args.len() {
    if candidate_deferred[idx] && candidate_vars[idx].iter().any(|v| independent_vars.contains(v)) {
      pass2.push(idx);
    } else {
      pass1.push(idx);
    }
  }

  if pass2.is_empty() {
    return (default_order, false);
  }

  pass1.extend(pass2);
  let reordered = pass1.iter().enumerate().any(|(pos, &idx)| pos != idx);
  (pass1, reordered)
}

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
  // A literal argument list has exact positional evidence. Reuse the
  // ordinary call path for the core helper and its proven local aliases.
  let is_core_apply = match &head_form {
    Calcit::Import(import) => import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "apply",
    Calcit::Local(local) => matches!(explicit_open::static_callee(local, scope_types),
      Some(Calcit::Fn { info, .. }) if info.def_ns.as_ref() == calcit::CORE_NS && info.name.as_ref() == "apply"),
    _ => false,
  };
  if is_core_apply
    && args.len() == 2
    && let Some(items) = literal_invocation_args(&args[1], scope_defs)
    && (resolve_type_value(&args[0], scope_types).is_some_and(|ty| ty.resolve_to_nonoptional_fn().is_some())
      || matches!(&args[0], Calcit::List(definition) if
        matches!(definition.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _)))
          || matches!(definition.first(), Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "fn" || sym.as_ref() == "defn"))
      || {
        let silent_warnings = RefCell::new(Vec::new());
        preprocess_expr(&args[0], scope_defs, scope_types, file_ns, &silent_warnings, call_stack)
          .ok()
          .and_then(|callee| resolve_type_value(&callee, scope_types))
          .is_some_and(|ty| ty.resolve_to_nonoptional_fn().is_some())
      })
  {
    note_legacy_migration_core_call(
      calcit::CORE_NS,
      "apply",
      call_location.clone().or_else(|| head.get_location()),
      file_ns,
    );
    explicit_open::note_callee_use(&head_form);
    return preprocess_list_call_at(
      &Arc::new(items.push_left(args[0].clone())),
      scope_defs,
      scope_types,
      file_ns,
      check_warnings,
      call_stack,
      call_location,
    );
  }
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

  // `.:field receiver` (and `receiver.:field`) is receiver-first shorthand for
  // external-object properties and nominal Struct fields. Legacy Map / dynamic
  // `m.:field` shorthand was removed in 0.63.0 (`E_REMOVED_TAG_ACCESS`).
  if let Calcit::Method(field_name, calcit::MethodKind::TagAccess) = &head_form {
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
          return Ok(Calcit::from(CalcitList::from(&[typed_access, processed_receiver])));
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
          );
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

  if !direct_method_call && !args.is_empty() {
    let first_arg = &args[0];
    match first_arg {
      Calcit::Tag(field_tag) if args.len() == 1 => {
        if let Some(type_info) = resolve_type_value(&head_form, scope_types) {
          if is_external_trait_field(type_info.as_ref(), field_tag.ref_str()) {
            let typed_access = Calcit::Method(Arc::from(field_tag.ref_str()), calcit::MethodKind::ExternalAccess(type_info));
            require_js_ffi_feature_for_operation(&typed_access, file_ns, def_name.as_ref(), check_warnings, call_stack)?;
            return Ok(Calcit::from(CalcitList::from(&[typed_access, head_form])));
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
              head_form,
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
            return Ok(nth_call);
          }

          if type_info.as_ref().resolve_to_struct().is_some() {
            if def_name.as_ref() != GENERATED_DEF && !inside_struct_match_expansion {
              check_field_in_struct(&head_form, first_arg, scope_types, file_ns, check_warnings);
            }
            return Ok(Calcit::from(CalcitList::from(&[
              Calcit::Proc(CalcitProc::NativeStructGet),
              head_form,
              first_arg.to_owned(),
            ])));
          }
          if is_anonymous_struct_type(type_info.as_ref()) {
            warn_required_struct_field_type(
              field_tag.ref_str(),
              &head_form,
              Some(type_info.as_ref()),
              RequiredStructFieldWarningContext {
                file_ns,
                def_name: def_name.as_ref(),
                location: first_arg.get_location(),
                call_stack,
              },
              check_warnings,
            );
            return Ok(Calcit::from(CalcitList::from(&[
              Calcit::Proc(CalcitProc::NativeStructGet),
              head_form,
              first_arg.to_owned(),
            ])));
          }
        }
        // For non-struct types (Dynamic, Fn, etc.), silently fall through —
        // `:tag` is a normal argument like `(list :a)` or `(f :a)`.
      }
      Calcit::Method(method_name, method_kind) => {
        // Postfix `(v .method)` on a union value must fail before typed lowering.
        union_types::reject_union_method_receiver(method_name, &head_form, scope_types, call_stack)?;
        // Only handle Invoke kinds (regular Calcit method calls)
        if matches!(method_kind, calcit::MethodKind::Invoke(_))
          && let Some(type_info) = resolve_type_value(&head_form, scope_types)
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
            let mut processed_args = CalcitList::new_inner_from(&[head_form]);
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
              &def_name,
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
              qualify_trait_bound_method_call(&typed_method, &processed_args, scope_types, file_ns, &def_name)
            {
              return Ok(qualified_call);
            }

            // Postfix syntax is normalized here rather than flowing through the
            // generic prefix-call branch below. Specialize it before returning
            // so typed source such as `m .keys` reaches codegen with the direct
            // `&scope:name` callable as its head instead of `invoke-method`.
            if let Some(optimized_call) = try_inline_method_call(&typed_method, &processed_args, scope_types, &call_info, call_stack)? {
              if let Some(expanded) =
                try_expand_inlined_typed_optional_access(&optimized_call, scope_types, file_ns, call_stack, call_location)?
              {
                return preprocess_recorded_lowering(
                  post_lowering::RewriteOrigin::TypedAccess,
                  || optimized_call.clone(),
                  &expanded,
                  scope_defs,
                  scope_types,
                  file_ns,
                  call_stack,
                );
              }
              return Ok(optimized_call);
            }

            return Ok(build_inlined_call(typed_method, &processed_args, scope_types, file_ns));
          }
          // For non-struct/trait types (Dynamic, Fn, etc.), silently fall through —
          // `.method` is a normal argument.
        }
        if file_ns != calcit::CORE_NS {
          let receiver_type = resolve_type_value(&head_form, scope_types);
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
                  location.clone(),
                ));
              }
              let message = format!(
                "[Error] postfix nominal method `.{method_name}` requires a statically known {receiver_requirement} receiver in {file_ns}/{def_name}, but its receiver source is {}; narrow it with a schema/assertion before using method syntax, or call {helper_hint} at an intentional Dynamic boundary",
                receiver_cause.label(),
              );
              if let Some(loc) = location {
                gen_check_warning_with_location_code(message, "E_DYNAMIC_NOMINAL_METHOD_RECEIVER", loc, check_warnings);
              } else {
                gen_check_warning_code(message, "E_DYNAMIC_NOMINAL_METHOD_RECEIVER", file_ns, check_warnings);
              }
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
                  location.clone(),
                ));
              }
              if warn_dyn_method_enabled() {
                let message = format!(
                  "[Warn] postfix method `.{method_name}` cannot be statically specialized in {file_ns}/{def_name} because its receiver source is {}; {}",
                  receiver_cause.label(),
                  receiver_cause.migration(),
                );
                if let Some(loc) = location {
                  gen_check_warning_with_location_code(message, "P_DYNAMIC_POSTFIX_METHOD", loc, check_warnings);
                } else {
                  gen_check_warning_code(message, "P_DYNAMIC_POSTFIX_METHOD", file_ns, check_warnings);
                }
              }
            }
          }
        }
      }
      _ => {}
    }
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
          ys = CalcitList::new_inner_from(std::slice::from_ref(&head_form));
          for item in processed_args.iter() {
            ys = ys.push(item.to_owned());
          }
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
          ys = CalcitList::new_inner_from(&[typed_method]);
          for item in processed_args.iter() {
            ys = ys.push(item.to_owned());
          }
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
          ys = CalcitList::new_inner_from(&[Calcit::Method(field_name.clone(), calcit::MethodKind::ExternalAccess(type_value))]);
          for item in processed_args.iter() {
            ys = ys.push(item.to_owned());
          }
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
            let local_type = if matches!(*local.type_info, CalcitTypeAnnotation::Dynamic) {
              scope_types.get(&local.sym).cloned()
            } else {
              Some(local.type_info.clone())
            };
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
              if let Some(loc) = head.get_location() {
                gen_check_warning_with_location_code(msg, "E_INSPECT_TYPE_DYNAMIC", loc, check_warnings);
              } else {
                gen_check_warning_code(msg, "E_INSPECT_TYPE_DYNAMIC", file_ns, check_warnings);
              }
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
          && let Some(optimized_call) = try_inline_method_call(call_head, &processed_args, scope_types, &call_info, call_stack)?
        {
          if let Some(expanded) =
            try_expand_inlined_typed_optional_access(&optimized_call, scope_types, file_ns, call_stack, call_location)?
          {
            return preprocess_recorded_lowering(
              post_lowering::RewriteOrigin::TypedAccess,
              || optimized_call.clone(),
              &expanded,
              scope_defs,
              scope_types,
              file_ns,
              call_stack,
            );
          }
          return Ok(optimized_call);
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

/// Keep function-contract temporaries off the recursive macro/syntax path.
#[inline(never)]
pub(super) fn preprocess_known_function_call(
  info: Arc<CalcitFn>,
  head_form: Calcit,
  args: CalcitList,
  call_info: &CallTypeCheckInfo,
  ctx: PreprocessContext,
) -> Result<Calcit, CalcitErr> {
  let PreprocessContext {
    scope_defs,
    scope_types,
    file_ns,
    check_warnings,
    call_stack,
    ..
  } = ctx;
  let def_name = call_info.def_name;
  let call_location = call_info.call_location.clone();
  match &*info.args {
    CalcitFnArgs::MarkedArgs(xs) => {
      check_fn_marked_args(xs, &info.arg_types, &args, file_ns, &info.name, def_name, check_warnings);
    }
    CalcitFnArgs::Args(xs) => {
      check_fn_args(xs, &info.arg_types, &args, file_ns, &info.name, def_name, check_warnings);
    }
  }
  let mut ys = CalcitList::new_inner_from(std::slice::from_ref(&head_form));
  let mut has_spread = false;
  let checked_contract = resolve_checked_call_contract(&info.def_ns, &info.name, &args, scope_types);
  if checked_contract.as_ref().is_some_and(|contract| contract.expected_types.is_some()) {
    explicit_open::note_callee_use(&head_form);
  }
  let preprocessing_expected_types = checked_contract
    .as_ref()
    .and_then(|contract| contract.expected_types.as_deref())
    .unwrap_or(&info.arg_types);
  let has_open_callback_input = |annotation: &Arc<CalcitTypeAnnotation>| {
    annotation
      .resolve_to_nonoptional_fn()
      .is_some_and(|signature| signature.arg_types.iter().any(|input| contains_dynamic_type(input.as_ref())))
  };
  let declared_callback_contract = info.arg_types.iter().any(has_open_callback_input)
    && (matches!(
      program::lookup_def_schema(&info.def_ns, &info.name).as_ref(),
      CalcitTypeAnnotation::Fn(_)
    ) || program::lookup_def_code(&info.def_ns, &info.name).is_some_and(|source| {
      let Calcit::List(forms) = source else { return false };
      let body_start = match forms.first().and_then(source_callable_name) {
        Some("defn") => 3,
        Some("fn") => 2,
        _ => return false,
      };
      forms
        .iter()
        .skip(body_start)
        .any(|form| CalcitTypeAnnotation::extract_surrounding_fn_annotation_from_hint_form(form).is_some())
    }));
  let mut preprocessing_type_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  // The type this call is expected to produce, kept to read the callee's
  // result variables from it (#2733).
  let offered_result = offered_call_result();
  // A later ordinary argument can be the only evidence for a type variable
  // returned by an earlier callback (for example `Fn() -> T, T`). Gather that
  // evidence before constructing callback context so the callback body cannot
  // choose the caller's T just because it appears first in source order.
  let pregathered = pregathered_call_generics(&info.generics, &info.arg_types, info.rest_type.as_ref());
  if contextual_generic_typing_enabled()
    && !info.generics.is_empty()
    && !pregathered.is_empty()
    && !args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  {
    let output_only = pregathered;
    for (arg_idx, arg) in args.iter().enumerate() {
      let Some(expected) = info.arg_types.get(arg_idx).or(info.rest_type.as_ref()) else {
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
      let mut candidate = preprocessing_type_bindings.clone();
      if actual.as_ref().prove_with_bindings(expected.as_ref(), &mut candidate).is_proven()
        && candidate.keys().all(|name| info.generics.contains(name))
      {
        candidate.retain(|name, _| preprocessing_type_bindings.contains_key(name) || output_only.contains(name));
        preprocessing_type_bindings = candidate;
      }
    }
  }

  // Process arguments with type-aware preprocessing for Fn-typed params.
  // A Fn-typed parameter offers its contract to the argument, so an inline
  // lambda there takes its parameter types from it.
  // For generic calls, preprocess independently typed arguments before
  // contextual arguments (such as bare tag literals) so operand order does
  // not affect type-variable resolution (#3179).
  let (arg_order, _reordered) = compute_generic_arg_preprocess_order(
    &args,
    &info.generics,
    &info.arg_types,
    info.rest_type.as_ref(),
    &preprocessing_type_bindings,
    contextual_generic_typing_enabled(),
  );
  let mut processed_args: Vec<Option<Calcit>> = vec![None; args.len()];
  for arg_idx in arg_order {
    let a = &args[arg_idx];
    if let Calcit::Syntax(CalcitSyntax::ArgSpread, _) = a {
      has_spread = true;
      processed_args[arg_idx] = Some(a.to_owned());
      continue;
    }

    // Recompute receiver-specialized contracts after earlier arguments have
    // been preprocessed. Raw collection literals may not expose K/V until
    // this point, while a following inline callback needs those concrete
    // types during its own preprocessing.
    let can_refresh_checked_contract =
      checked_call_contract_arity(&info.def_ns, &info.name).is_some_and(|required_arity| args.len() == required_arity);
    let can_refresh_core_types = type_checking::core_callback_refresh_arity(&info) == Some(args.len());
    let callee_cases_schema = match program::lookup_def_schema(&info.def_ns, &info.name).as_ref() {
      CalcitTypeAnnotation::Fn(fn_annot) if !fn_annot.cases.is_empty() => Some(fn_annot.clone()),
      _ => None,
    };
    let can_refresh_cases = callee_cases_schema.is_some();
    let staged_args = if arg_idx > 0 && (can_refresh_checked_contract || can_refresh_core_types || can_refresh_cases) {
      let contextual_arg = resolve_callback_constructor(a, scope_defs, scope_types, file_ns, check_warnings, call_stack)?;
      let staged_values = args
        .iter()
        .enumerate()
        .map(|(idx, original)| {
          if idx == arg_idx {
            contextual_arg.clone()
          } else if let Some(done) = processed_args[idx].as_ref() {
            done.clone()
          } else {
            original.clone()
          }
        })
        .collect::<Vec<_>>();
      Some(CalcitList::from(staged_values.as_slice()))
    } else {
      None
    };
    let refreshed_checked_contract = if can_refresh_checked_contract {
      staged_args
        .as_ref()
        .and_then(|staged| resolve_checked_call_contract(&info.def_ns, &info.name, staged, scope_types))
    } else {
      None
    };
    let refreshed_core_types = if can_refresh_core_types {
      staged_args
        .as_ref()
        .and_then(|staged| type_checking::specialize_core_callback_expected_types(info.as_ref(), staged, scope_types, &info.arg_types))
    } else {
      None
    };
    let refreshed_case = if refreshed_checked_contract.is_none()
      && refreshed_core_types.is_none()
      && let Some(schema) = callee_cases_schema.as_ref()
      && let Some(staged) = staged_args.as_ref()
    {
      select_fn_case(schema, &info.def_ns, staged, scope_types).and_then(|case| {
        let expected = instantiate_fn_case_expected_types(&case, &info.def_ns, staged, scope_types)?;
        Some((case, expected))
      })
    } else {
      None
    };
    let active_expected_types = refreshed_checked_contract
      .as_ref()
      .and_then(|contract| contract.expected_types.as_deref())
      .or(refreshed_core_types.as_deref())
      .or_else(|| refreshed_case.as_ref().map(|(_, expected)| expected.as_slice()))
      .unwrap_or(preprocessing_expected_types);
    if refreshed_checked_contract
      .as_ref()
      .is_some_and(|contract| contract.expected_types.is_some())
      || refreshed_core_types.is_some()
      || refreshed_case
        .as_ref()
        .is_some_and(|(_, expected)| expected.iter().any(|annotation| annotation.resolve_to_nonoptional_fn().is_some()))
    {
      explicit_open::note_callee_use(&head_form);
    }

    // Set expected fn type hint if this arg position has a Fn-typed param
    let expected_type = expected_param_type_at(
      active_expected_types,
      (!has_spread && contextual_generic_typing_enabled())
        .then_some(info.rest_type.as_ref())
        .flatten(),
      arg_idx,
    )
    .and_then(|expected| {
      let expected = if contextual_generic_typing_enabled() {
        expected.substitute_type_vars_with_where_bounds(&preprocessing_type_bindings, &info.where_bounds)
      } else {
        // Without contextual generic typing, `preprocessing_type_bindings` is not populated.
        // If a callback parameter uses a callee-owned associated-type projection (e.g. `T::Item`),
        // project it from the already-processed receiver when concrete (excluding syntax lists),
        // and otherwise drop the offer so an uninstantiated `T::Item` never leaks into a lambda.
        let has_uninstantiated_assoc = |candidate: &CalcitTypeAnnotation| {
          candidate.resolve_to_fn().is_some_and(|signature| {
            signature.arg_types.iter().chain(signature.rest_type.iter()).any(|input| {
              input.any_component(|node| {
                matches!(node, CalcitTypeAnnotation::AssocType(base, _, _)
                if matches!(base.as_ref(), CalcitTypeAnnotation::TypeVar(name)
                  if info.generics.iter().any(|g| {
                    crate::calcit::type_annotation::source_type_variable(g)
                      == crate::calcit::type_annotation::source_type_variable(name)
                  })))
              })
            })
          })
        };
        if has_uninstantiated_assoc(expected.as_ref()) {
          let projected = if arg_idx > 0
            && let Some(first_arg) = processed_args.first().and_then(Option::as_ref)
            && let Some(CalcitTypeAnnotation::TypeVar(param0)) = info.arg_types.first().map(Arc::as_ref)
            && let Some(actual0) = resolve_type_value(first_arg, scope_types)
            && !matches!(actual0.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::TypeVar(_))
            && !matches!(actual0.as_ref(), CalcitTypeAnnotation::List(item) if checked_call_contract::is_syntax_member(item))
          {
            let mut one_binding = HashMap::new();
            one_binding.insert(param0.clone(), actual0);
            let candidate = expected.substitute_type_vars_with_where_bounds(&one_binding, &info.where_bounds);
            (!has_uninstantiated_assoc(candidate.as_ref()) && !has_open_callback_input(&candidate)).then_some(candidate)
          } else {
            None
          };
          projected?
        } else {
          expected
        }
      };
      // Nominal names in the callee schema resolve in its declaration namespace, not the caller's (#2027).
      Some(resolve_namespace_type_refs_for_body(expected, &info.def_ns))
    });
    let mut callback_output_binders = if let Some((case, _)) = refreshed_case.as_ref() {
      case.generics.as_ref().clone()
    } else if refreshed_checked_contract.is_none() {
      info.generics.as_ref().clone()
    } else {
      vec![]
    };
    if let Some(contract) = refreshed_checked_contract.as_ref() {
      let contract_outputs = crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&contract.return_type));
      for signature in contract
        .expected_types
        .iter()
        .flatten()
        .filter_map(|expected| expected.as_function())
      {
        for binder in crate::calcit::type_annotation::free_type_variable_names(std::slice::from_ref(&signature.return_type)) {
          // A single callback also owns a provisional output slot. Captured
          // lexical variables already have identities and must stay rigid;
          // their source spelling cannot make them callee-owned outputs.
          if crate::calcit::type_annotation::source_type_variable(&binder) == binder.as_ref()
            && contract_outputs.contains(&binder)
            && !callback_output_binders.contains(&binder)
          {
            callback_output_binders.push(binder);
          }
        }
      }
    }

    HostSinkFrame::set_current_arg_host_nullish(!has_spread && expected_type.as_ref().is_some_and(is_js_nullish_param));
    // A callback's declared input is evidence, including an explicit
    // open payload or a generic input fixed by an earlier argument.
    // Do not relabel an inferred callable placeholder.
    let bound_generic_callback_inputs = info
      .arg_types
      .get(arg_idx)
      .is_some_and(|annotation| has_bound_generic_callback_input(annotation, &preprocessing_type_bindings));
    let member_inputs = refreshed_core_types.is_some()
      || refreshed_case.is_some()
      || bound_generic_callback_inputs
      || (declared_callback_contract && info.arg_types.get(arg_idx).is_some_and(has_open_callback_input));
    let warnings_before = check_warnings.borrow().len();
    // A core parameter that the receiver fixes (the field type in `assoc` on
    // a struct) also types the members of a literal written there (#2733).
    let receiver_fixed = if info.def_ns.as_ref() == calcit::CORE_NS
      && !has_spread
      && matches!(a, Calcit::List(_))
      && expected_type
        .as_ref()
        .is_none_or(|expected| expected.contains_type_var() || matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic))
    {
      let staged = args
        .iter()
        .enumerate()
        .map(|(idx, original)| processed_args[idx].clone().unwrap_or_else(|| original.clone()))
        .collect::<Vec<_>>();
      type_checking::specialize_core_expected_types(&info, &CalcitList::from(staged.as_slice()), scope_types, &info.arg_types)
        .and_then(|specialized| specialized.get(arg_idx).cloned())
        .filter(|expected| !expected.contains_type_var() && !matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic))
    } else {
      None
    };
    // What the call's own expected type says about this argument: the
    // callee's result pattern is matched against it, and the variables it
    // fixes fill this parameter. The reading is contextual only; the
    // argument still has to prove the variables on its own (#2733).
    let offered_bindings = if has_spread {
      None
    } else {
      let pattern = refreshed_checked_contract
        .as_ref()
        .or(checked_contract.as_ref())
        .map(|contract| &contract.return_type)
        .or_else(|| refreshed_case.as_ref().map(|(case, _)| &case.return_type))
        .unwrap_or(&info.return_type);
      let pattern = resolve_namespace_type_refs_for_body(
        pattern.substitute_type_vars_with_where_bounds(&preprocessing_type_bindings, &info.where_bounds),
        &info.def_ns,
      );
      contextual_offered_result_bindings(offered_result.as_ref(), &pattern)
    };
    let offered_slot = offered_value_slot(offered_bindings.as_ref(), expected_type.as_ref());
    let offered_fn_inputs = offered_callback_inputs(offered_bindings.as_ref(), expected_type.as_ref());
    let offered_return = offered_callback_return(offered_bindings.as_ref(), expected_type.as_ref());
    let receiver_fixed = receiver_fixed.or_else(|| offered_slot.clone().filter(|_| !matches!(a, Calcit::Tag(_))));
    // A bare tag at a definite enum parameter names its zero-payload variant (#2701).
    // A generic or untyped core parameter counts once the receiver fixes it, as
    // `assoc` on a struct fixes the value to the field type (#2722).
    let tag_expected = if !matches!(a, Calcit::Tag(_)) {
      None
    } else if let Some(expected) = expected_type
      .as_ref()
      .map(|expected| match expected.as_ref() {
        CalcitTypeAnnotation::Variadic(item) => item.clone(),
        _ => expected.clone(),
      })
      .or_else(|| {
        // Later rest arguments have no slot of their own in the expected list.
        (!has_spread && arg_idx >= info.arg_types.len() && contextual_generic_typing_enabled())
          .then(|| info.rest_type.as_ref())
          .flatten()
          .map(|rest| {
            resolve_namespace_type_refs_for_body(
              rest.substitute_type_vars_with_where_bounds(&preprocessing_type_bindings, &info.where_bounds),
              &info.def_ns,
            )
          })
      })
      && !expected.contains_type_var()
      && !matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic)
    {
      // Type variables bound by earlier arguments are already substituted,
      // so `(= color :red)` reads the tag as the enum of `color` (#2733).
      Some(expected)
    } else if let Some(slot) = offered_slot {
      Some(slot)
    } else if info.def_ns.as_ref() == calcit::CORE_NS && !has_spread {
      let staged = args
        .iter()
        .enumerate()
        .map(|(idx, original)| processed_args[idx].clone().unwrap_or_else(|| original.clone()))
        .collect::<Vec<_>>();
      type_checking::specialize_core_expected_types(&info, &CalcitList::from(staged.as_slice()), scope_types, &info.arg_types)
        .and_then(|specialized| specialized.get(arg_idx).cloned())
        .filter(|expected| !expected.contains_type_var())
    } else {
      None
    };
    let tag_position = tag_expected
      .as_ref()
      .map(|_| (format!("arg {} of `{}`", arg_idx + 1, info.name).into(), call_location.clone()));
    let result = preprocess_argument_with_offered_return(
      a,
      tag_expected
        .as_ref()
        .or(receiver_fixed.as_ref())
        .or(offered_fn_inputs.as_ref())
        .or(expected_type.as_ref())
        .map(|annotation| (annotation, member_inputs, callback_output_binders.as_slice())),
      offered_return,
      tag_position,
      scope_defs,
      scope_types,
      file_ns,
      check_warnings,
      call_stack,
    );

    // Always clear the hints after preprocessing, even on error
    HostSinkFrame::set_current_arg_host_nullish(false);

    let form = result?;
    // Same empty-seed widening as the proc and method folds (#2646).
    let is_fold = can_refresh_core_types && arg_idx == 2 && matches!(info.name.as_ref(), "fold" | "foldl" | "reduce");
    let fold_prefix = if is_fold
      && let (Some(receiver), Some(seed)) = (
        processed_args.first().and_then(Option::as_ref),
        processed_args.get(1).and_then(Option::as_ref),
      ) {
      Some(CalcitList::new_inner_from(&[head_form.clone(), receiver.clone(), seed.clone()]))
    } else {
      None
    };
    let form = match fold_prefix
      .as_ref()
      .and_then(|prefix| widened_fold_accumulator(is_fold, prefix, expected_type.as_ref(), &form, scope_types))
    {
      Some(widened) => {
        check_warnings.borrow_mut().truncate(warnings_before);
        let result = preprocess_argument_with_context(
          a,
          Some((&widened, member_inputs, callback_output_binders.as_slice())),
          scope_defs,
          scope_types,
          file_ns,
          check_warnings,
          call_stack,
        );
        result?
      }
      None => form,
    };
    // `nil->option` and parameters that declare nullability admit an explicit
    // nil join (`if cond val nil`), never an else-less `if`/`when` (`&unit`).
    let nil_policy = if is_nil_bridge_head(&head_form)
      || expected_type
        .as_ref()
        .is_some_and(|expected| matches!(expected.as_ref(), CalcitTypeAnnotation::Nullable(_, _)))
    {
      NilBranchPolicy::AllowNilJoinOnly
    } else {
      NilBranchPolicy::RejectAll
    };
    check_value_position_nil_branch(&form, "call argument", nil_policy, scope_types, file_ns, call_stack, None)?;

    if let Some(expected) = expected_type.as_ref() {
      reject_strict_bare_enum_constructor_value(&form, expected, scope_types, file_ns, def_name, call_stack, call_location.clone())?;
    }

    if contextual_generic_typing_enabled()
      && (!info.generics.is_empty() || checked_contract.is_some() || refreshed_checked_contract.is_some())
      && let Some(binding_expected) = expected_param_type_at(&info.arg_types, info.rest_type.as_ref(), arg_idx)
        .or_else(|| expected_param_type_at(active_expected_types, None, arg_idx))
      && !(matches!(binding_expected.as_ref(), CalcitTypeAnnotation::TypeVar(_))
        && empty_container_has_no_type_evidence(&form, binding_expected.as_ref()))
      && let Some(actual) = resolve_type_value(&form, scope_types)
    {
      // Carry forward non-Never bindings so concrete peers refine an earlier Never slot.
      let mut candidate = preprocessing_type_bindings
        .iter()
        .filter(|(_, ty)| !matches!(ty.as_ref(), CalcitTypeAnnotation::Never))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect::<HashMap<_, _>>();
      let substituted_expected = binding_expected.substitute_type_vars(&candidate);
      let mut proof = scope_types.call_type_proof(
        &info.generics,
        std::slice::from_ref(&substituted_expected),
        std::slice::from_ref(&actual),
      );
      let direct_proof = if proof.prove(actual.as_ref(), substituted_expected.as_ref()).is_proven() {
        for generic in info.generics.iter() {
          if let Some(bound) = proof.result(&CalcitTypeAnnotation::TypeVar(generic.clone())) {
            candidate.insert(generic.clone(), bound);
          }
        }
        true
      } else {
        false
      };
      // Infer the callee's variables from a concrete monomorphic callable,
      // then prove its specialized contract with the normal variance rules.
      // Compatibility alone must never grant input or return evidence.
      let inferred_callable_proof = !direct_proof
        && !actual.contains_type_var()
        && matches!(actual.as_ref(), CalcitTypeAnnotation::Fn(signature) if signature.generics.is_empty())
        && binding_expected
          .resolve_to_fn()
          .is_some_and(|signature| signature.generics.is_empty())
        && actual.compatible_with_bindings(binding_expected.as_ref(), &mut candidate)
        && candidate
          .keys()
          .all(|name| preprocessing_type_bindings.contains_key(name) || info.generics.contains(name))
        && actual
          .prove_with_bindings(binding_expected.substitute_type_vars(&candidate).as_ref(), &mut candidate.clone())
          .is_proven();
      if direct_proof || inferred_callable_proof {
        for (k, v) in &preprocessing_type_bindings {
          if matches!(v.as_ref(), CalcitTypeAnnotation::Never) {
            candidate.entry(k.clone()).or_insert_with(|| v.clone());
          }
        }
        // Keep a proven open binding: dropping it leaves the callee's raw generic
        // names in callback context, where they read as rigid caller variables (#2086).
        preprocessing_type_bindings = candidate;
      }
    }

    processed_args[arg_idx] = Some(form);
  }
  for form in processed_args.into_iter().flatten() {
    ys = ys.push(form);
  }
  let processed_call_args = CalcitList::from(ys.drop_left());
  let is_core_fold_traversal = info.def_ns.as_ref() == calcit::CORE_NS && matches!(info.name.as_ref(), "any?" | "every?" | "each");
  let is_public_predicate = info.def_ns.as_ref() == calcit::CORE_NS && matches!(info.name.as_ref(), "empty?" | "contains?");
  let is_indexed_access = info.def_ns.as_ref() == calcit::CORE_NS && matches!(info.name.as_ref(), "get" | "nth" | "first" | "last");
  let is_core_collection_update =
    info.def_ns.as_ref() == calcit::CORE_NS && matches!(info.name.as_ref(), "assoc" | "update" | "dissoc");
  let expanded_special_args =
    if (is_public_predicate || is_core_fold_traversal || is_indexed_access || is_core_collection_update) && has_spread {
      type_inference::expand_literal_call_arguments(&processed_call_args).ok()
    } else {
      None
    };
  let expanded_predicate_args = if is_public_predicate { expanded_special_args.clone() } else { None };
  let expanded_check_args = if is_public_predicate || is_core_fold_traversal || is_indexed_access || is_core_collection_update {
    expanded_special_args.as_ref()
  } else {
    None
  };
  let mut call_has_type_warnings = false;
  if has_spread {
    if is_core_fold_traversal
      && let Some(expanded) = &expanded_special_args
      && expanded.len() == 2
    {
      reject_strict_unsupported_fold_collection_receiver(
        &head_form,
        &expanded[0],
        scope_types,
        file_ns,
        call_stack,
        call_location.clone(),
      )?;
    }
    reject_known_non_list_spreads(&processed_call_args, scope_types, call_stack, call_location.clone())?;
    let warnings_before_call_check = check_warnings.borrow().len();
    type_checking::check_fn_call_arity(
      &head_form,
      effective_user_call_schema(info.as_ref()).as_ref(),
      &processed_call_args,
      call_info,
      "E_FN_ARG_TYPE_MISMATCH",
      check_warnings,
    );
    reject_strict_unproven_generic_relation(
      &head_form,
      expanded_check_args.unwrap_or(&processed_call_args),
      effective_user_call_schema(info.as_ref()).as_ref(),
      scope_types,
      file_ns,
      call_stack,
      call_location.clone(),
    )?;
    if is_indexed_access && let Some(expanded) = &expanded_special_args {
      try_expand_typed_optional_access_call_at(
        &info.def_ns,
        &info.name,
        expanded,
        scope_types,
        file_ns,
        call_stack,
        call_location.clone(),
      )?;
      if let Some(contract) = resolve_checked_call_contract(&info.def_ns, &info.name, expanded, scope_types)
        && let Some(expected_types) = contract.expected_types.as_deref()
      {
        explicit_open::note_callee_use(&head_form);
        reject_strict_unproven_specialized_contract(&head_form, expanded, expected_types, true, scope_types, file_ns, call_stack)?;
      }
    }
    check_user_fn_arg_types(
      info.as_ref(),
      &head_form,
      expanded_check_args.unwrap_or(&processed_call_args),
      scope_types,
      call_info,
      check_warnings,
    );
    call_has_type_warnings = check_warnings.borrow().len() > warnings_before_call_check;
  }
  reject_pending_async_arguments(&head_form, &processed_call_args, scope_types, call_stack)?;
  if matches!(&head_form, Calcit::Import(_)) {
    note_legacy_fn_migration(info.as_ref(), &processed_call_args, scope_types, call_location.clone(), file_ns);
  }
  if !has_spread {
    let mut current_args = processed_call_args;
    if is_core_fold_traversal && current_args.len() == 2 {
      reject_strict_unsupported_fold_collection_receiver(
        &head_form,
        &current_args[0],
        scope_types,
        file_ns,
        call_stack,
        call_location.clone(),
      )?;
    }
    let checked_contract = resolve_checked_call_contract(&info.def_ns, &info.name, &current_args, scope_types);
    let checked_expected_types = checked_contract.as_ref().and_then(|contract| contract.expected_types.as_deref());
    // Core helpers such as `get` resolve to ordinary functions, so validate
    // their statically known struct fields in this branch as well.
    check_struct_field_access(&head_form, &current_args, scope_types, file_ns, call_stack, check_warnings);
    reject_strict_bare_enum_constructor_comparison(&head_form, &current_args, scope_types, file_ns, def_name, call_stack)?;
    reject_strict_nominal_enum_stringification(&head_form, &current_args, scope_types, file_ns, def_name, call_stack)?;
    union_types::reject_union_value_use(&head_form, &current_args, scope_types, call_stack)?;
    warn_on_nominal_enum_legacy_absence_use_at(
      &head_form,
      &current_args,
      scope_types,
      file_ns,
      def_name,
      preferred_source_call_location(call_location.clone(), call_stack),
      check_warnings,
    );
    warn_on_option_erased_to_nil(&head_form, &current_args, scope_types, file_ns, call_stack);
    reject_or_warn_on_js_nullish_predicate_mismatch(
      &head_form,
      &current_args,
      scope_types,
      file_ns,
      def_name,
      check_warnings,
      call_stack,
    )?;
    let mut any_rewritten = false;
    // Rewrite hashmap literal args to struct literals when the expected type is a struct
    if let Some(rewritten) = try_rewrite_map_args_to_structs(
      info.as_ref(),
      checked_expected_types,
      &current_args,
      scope_types,
      file_ns,
      def_name,
      check_warnings,
    ) {
      current_args = rewritten;
      any_rewritten = true;
    }
    // Rewrite loose struct literal args (`?{}`) to struct literals when the expected type is a struct
    if let Some(rewritten) = try_rewrite_loose_struct_args_to_structs(
      info.as_ref(),
      checked_expected_types,
      &current_args,
      scope_types,
      file_ns,
      def_name,
      check_warnings,
    ) {
      current_args = rewritten;
      any_rewritten = true;
    }
    // Rewrite untyped enum literal args to named enums when the expected type is an enum
    if let Some(rewritten) = try_rewrite_enum_args_to_named_enums(
      info.as_ref(),
      checked_expected_types,
      &current_args,
      file_ns,
      def_name,
      check_warnings,
    ) {
      current_args = rewritten;
      any_rewritten = true;
    }
    // Rebuild ys only once after all rewrites
    if any_rewritten {
      let mut new_ys = CalcitList::new_inner_from(std::slice::from_ref(&head_form));
      for (item, original) in current_args.iter().zip(ys.iter().skip(1)) {
        // Contextual lowering happens after argument preprocessing. Validate
        // the manufactured constructor with the same field contract as source
        // constructors, before its nominal type can hide invalid payloads.
        if item != original
          && let Calcit::List(constructor) = item
          && let Some(head) = constructor.first()
        {
          let constructor_args = constructor.drop_left();
          reject_opaque_component_handle_construction(head, &constructor_args, call_stack, call_location.clone())?;
          reject_opaque_js_callable_construction(head, &constructor_args, call_stack, call_location.clone())?;
          if matches!(head, Calcit::Proc(CalcitProc::NativeNamedEnumNew)) {
            reject_strict_unproven_enum_payload(&constructor_args, scope_types, file_ns, call_stack, call_location.clone())?;
            check_enum_construction(&constructor_args, scope_types, file_ns, def_name, check_warnings);
          }
          check_struct_construction_fields(
            head,
            &constructor_args,
            scope_types,
            (file_ns, def_name),
            call_location.clone(),
            call_stack,
            check_warnings,
          )?;
        }
        new_ys = new_ys.push(item.to_owned());
      }
      ys = new_ys;
    }
    // Check indexed access before core/generic `:where` checks so Tuple `nth`
    // (`E_TUPLE_INDEX` / direct `&list:nth` lowering) and unsupported concrete
    // receivers (`E_UNSUPPORTED_INDEXED_RECEIVER` / `E_STRUCT_FIELD_OPTIONAL_LOOKUP`)
    // retain their dedicated diagnostics and lowering.
    if is_indexed_access
      && let Some(expanded) = try_expand_typed_optional_access_call_at(
        &info.def_ns,
        &info.name,
        &current_args,
        scope_types,
        file_ns,
        call_stack,
        call_location.clone(),
      )?
    {
      let is_tuple_nth = info.name.as_ref() == "nth"
        && current_args
          .first()
          .and_then(|receiver| resolve_type_value(receiver, scope_types))
          .is_some_and(|ty| {
            let ty = CalcitTypeAnnotation::expand_schema_alias(&resolve_bound_type_slot_chain(ty));
            matches!(ty.as_ref(), CalcitTypeAnnotation::Tuple(_))
          });
      if is_tuple_nth {
        explicit_open::note_callee_use(&head_form);
        return preprocess_recorded_lowering(
          post_lowering::RewriteOrigin::TypedAccess,
          || {
            let mut call = vec![head_form.clone()];
            call.extend(current_args.iter().cloned());
            Calcit::from(call)
          },
          &expanded,
          scope_defs,
          scope_types,
          file_ns,
          call_stack,
        );
      }
    }
    check_core_fn_arg_types(
      info.as_ref(),
      &current_args,
      scope_types,
      file_ns,
      def_name,
      call_location.clone(),
      check_warnings,
    );
    let effective_schema = effective_user_call_schema(info.as_ref());
    let effective_schema = if let Some(contract) = checked_contract.as_ref()
      && let Some(expected_types) = contract.expected_types.as_ref()
    {
      // Every gate must check the same receiver-specialized contract. Rebinding
      // a shared output against the original generic schema would narrow it
      // again after the independently inferred callback results were joined.
      let mut signature = effective_schema.as_ref().clone();
      signature.arg_types.clone_from(expected_types);
      signature.return_type = contract.return_type.clone();
      Arc::new(signature)
    } else {
      effective_schema
    };
    reject_strict_dynamic_nominal_argument(
      &head_form,
      &current_args,
      effective_schema.as_ref(),
      scope_types,
      file_ns,
      call_stack,
    )?;
    // Callback specialization must not narrow the receiver's open members.
    // Other core specializations can describe operations with intentional
    // runtime rejection; their input policy is not changed by callback context.
    let core_expected_types =
      type_checking::specialize_core_callback_expected_types(&info, &current_args, scope_types, &info.arg_types)
        .filter(|types| types.iter().any(|annotation| annotation.resolve_to_nonoptional_fn().is_some()));
    if let Some(expected_types) = checked_expected_types.or(core_expected_types.as_deref()) {
      explicit_open::note_callee_use(&head_form);
      reject_strict_unproven_specialized_contract(&head_form, &current_args, expected_types, true, scope_types, file_ns, call_stack)?;
    }
    reject_strict_unproven_generic_relation(
      &head_form,
      &current_args,
      effective_schema.as_ref(),
      scope_types,
      file_ns,
      call_stack,
      call_location.clone(),
    )?;
    let warnings_before_call_check = check_warnings.borrow().len();
    check_user_fn_arg_types(info.as_ref(), &head_form, &current_args, scope_types, call_info, check_warnings);
    call_has_type_warnings = check_warnings.borrow().len() > warnings_before_call_check;
  }
  // Check canonical calls, local aliases, and expandable literal spreads against the indexed access contract.
  if is_indexed_access && !call_has_type_warnings {
    let current_args = if has_spread {
      expanded_special_args.clone()
    } else {
      Some(CalcitList::from(ys.drop_left()))
    };
    if let Some(current_args) = current_args
      && let Some(expanded) = try_expand_typed_optional_access_call_at(
        &info.def_ns,
        &info.name,
        &current_args,
        scope_types,
        file_ns,
        call_stack,
        call_location.clone(),
      )?
    {
      let is_tuple_nth = info.name.as_ref() == "nth"
        && current_args
          .first()
          .and_then(|receiver| resolve_type_value(receiver, scope_types))
          .is_some_and(|ty| {
            let ty = CalcitTypeAnnotation::expand_schema_alias(&resolve_bound_type_slot_chain(ty));
            matches!(ty.as_ref(), CalcitTypeAnnotation::Tuple(_))
          });
      if !has_spread || is_tuple_nth {
        explicit_open::note_callee_use(&head_form);
        return preprocess_recorded_lowering(
          post_lowering::RewriteOrigin::TypedAccess,
          || {
            let mut call = vec![head_form.clone()];
            call.extend(current_args.iter().cloned());
            Calcit::from(call)
          },
          &expanded,
          scope_defs,
          scope_types,
          file_ns,
          call_stack,
        );
      }
    }
  }
  // A spread retains its source evaluation path, even when its literal
  // elements provide all the evidence needed for the call-site checks.
  if !has_spread && let Calcit::Import(CalcitImport { ns, def, .. }) = &head_form {
    let current_args = CalcitList::from(ys.drop_left());
    if ns.as_ref() == calcit::CORE_NS
      && (!bundled_predicate_guards().contains_key(def.as_ref()) || program::has_bundled_core_source())
      && let Some(specialized) = try_specialize_polymorphic_call(ns, def, &current_args, scope_types, file_ns)
    {
      let specialized = check_and_lower_specialized_struct_update(specialized, scope_types, file_ns, call_stack)?;
      if call_has_type_warnings {
        // Keep a rejected call's checked source head, while still running
        // mandatory nominal-write proof before skipping optimization.
        return Ok(Calcit::from(CalcitList::from(ys)));
      }
      return Ok(specialized);
    }
  }
  // Check canonical calls and aliases against the same effective arguments.
  if is_public_predicate && !call_has_type_warnings && (!has_spread || expanded_predicate_args.is_some()) {
    let current_args = expanded_predicate_args.unwrap_or_else(|| CalcitList::from(ys.drop_left()));
    let def = &info.name;
    let requires_bool_return = true;
    if matches!((def.as_ref(), current_args.len()), ("empty?", 1) | ("contains?", 2))
      && let Some(receiver) = current_args.first()
      && let Some(receiver_type) =
        resolve_type_value(receiver, scope_types).map(|ty| CalcitTypeAnnotation::expand_value_type_aliases(&ty))
      && let Some(dispatch) = public_predicate_dispatch(receiver, receiver_type.as_ref(), def, file_ns, scope_types)
      && let Some(selected) = checked_predicate_method(
        &receiver_type,
        &dispatch,
        def,
        &current_args,
        scope_types,
        call_stack,
        call_location.clone(),
      )?
      && !has_spread
      && matches!(&head_form, Calcit::Import(import) if import.ns == info.def_ns && import.def == info.name)
    {
      let expanded = match selected {
        PredicateTarget::Interface => {
          Calcit::from(current_args.push_left(Calcit::Method(def.clone(), calcit::MethodKind::Invoke(receiver_type.clone()))))
        }
        PredicateTarget::Implementation(selected) => {
          let proven = (!requires_bool_return
            || type_inference::infer_type_from_expr(selected.entry, scope_types)
              .and_then(|annotation| annotation.resolve_to_nonoptional_fn())
              .is_some_and(|signature| matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Bool)))
            && type_inference::fixed_call_arguments_are_proven(selected.entry, &current_args.to_vec());
          if !proven {
            return Ok(Calcit::from(CalcitList::from(ys)));
          }
          let Some(callable) =
            pick_callable_from_method_entry(selected.entry, selected.impl_value, &receiver_type, def, file_ns, call_stack)?
          else {
            return Ok(Calcit::from(CalcitList::from(ys)));
          };
          build_inlined_call(callable, &current_args, scope_types, file_ns)
        }
      };
      return preprocess_recorded_lowering(
        post_lowering::RewriteOrigin::MethodInline,
        || Calcit::from(CalcitList::from(ys)),
        &expanded,
        scope_defs,
        scope_types,
        file_ns,
        call_stack,
      );
    }
  }
  if has_spread {
    ys = ys.prepend(Calcit::Syntax(CalcitSyntax::CallSpread, info.def_ns.to_owned()));
  }
  Ok(Calcit::from(CalcitList::from(ys)))
}

pub(super) fn source_callable_name(value: &Calcit) -> Option<&str> {
  match value {
    Calcit::Symbol { sym, .. } => Some(sym.as_ref()),
    Calcit::Import(CalcitImport { def, .. }) => Some(def.as_ref()),
    Calcit::Syntax(name, _) => Some(name.as_ref()),
    _ => None,
  }
}

pub(super) fn try_rewrite_struct_enum_constructor_head_call(
  head_form: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
  _call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  // Constructor sugar is only valid when the head is the data definition itself.
  // A struct instance and its struct prototype intentionally share most type
  // information, so `resolve_type_value` alone cannot distinguish them.
  let constructor_kind = match head_form {
    Calcit::StructDef(_) => Some("defstruct"),
    Calcit::EnumDef(_) => Some("defenum"),
    Calcit::Import(CalcitImport { ns, def, .. }) => data_definition_kind(ns, def),
    Calcit::Symbol { sym, info, .. } => data_definition_kind(&info.at_ns, sym),
    // A local bound to `defstruct` / `defenum` carries the definition type
    // itself; a local holding an instance carries the value type instead.
    Calcit::Local(_) => match resolve_type_value(head_form, scope_types).as_deref() {
      Some(CalcitTypeAnnotation::StructDef(_)) => Some("defstruct"),
      Some(CalcitTypeAnnotation::EnumDef(_)) => Some("defenum"),
      _ => None,
    },
    _ => None,
  };

  // Method-call syntax `(Type .method ...)` passes `Calcit::Method` as the
  // first argument and must fall through to postfix method dispatch below.
  if matches!(args.first(), Some(Calcit::Method(..))) {
    return Ok(None);
  }

  let Some(type_info) = resolve_type_value(head_form, scope_types) else {
    return Ok(None);
  };

  let resolved_struct_definition = match type_info.as_ref() {
    CalcitTypeAnnotation::StructDef(struct_def) => Some((struct_def.as_ref().clone(), None)),
    other => other.resolve_to_struct_with_ref(),
  };
  if constructor_kind == Some("defstruct")
    && let Some((struct_def, ns_def_path)) = resolved_struct_definition
  {
    if !args.len().is_multiple_of(2) {
      gen_check_warning_code(
        format!(
          "[Error] struct constructor rewrite skipped: `{}` has {} positional argument(s), expected key/value pairs, at {}/{}",
          brief_type_of_value(head_form),
          args.len(),
          file_ns,
          def_name,
        ),
        "E_STRUCT_CONSTRUCTOR_ARGS",
        file_ns,
        check_warnings,
      );
      return Ok(None);
    }

    let mut provided_fields: std::collections::HashMap<EdnTag, &Calcit> = std::collections::HashMap::new();
    let args_items = args.to_vec();
    for chunk in args_items.chunks(2) {
      if let [Calcit::Tag(key), value] = chunk {
        if !struct_def.fields.iter().any(|f| f == key) {
          gen_check_warning_code(
            format!(
              "[Error] struct constructor rewrite skipped for `{}`: key `:{}` is not a field of struct `{}` at {}/{}",
              brief_type_of_value(head_form),
              key,
              struct_def.name,
              file_ns,
              def_name,
            ),
            "E_UNKNOWN_STRUCT_FIELD",
            file_ns,
            check_warnings,
          );
          return Ok(None);
        }
        if provided_fields.insert(key.to_owned(), value).is_some() {
          gen_check_warning_code(
            format!(
              "[Error] struct constructor rewrite skipped for `{}`: duplicate field `:{}` at {}/{}",
              struct_def.name, key, file_ns, def_name,
            ),
            "E_STRUCT_DUPLICATE_FIELD",
            file_ns,
            check_warnings,
          );
          return Ok(None);
        }
      } else {
        gen_check_warning_code(
          format!(
            "[Error] struct constructor rewrite skipped for `{}`: all arguments must be tag/value pairs at {}/{}",
            brief_type_of_value(head_form),
            file_ns,
            def_name,
          ),
          "E_STRUCT_CONSTRUCTOR_ARGS",
          file_ns,
          check_warnings,
        );
        return Ok(None);
      }
    }

    for (idx, field) in struct_def.fields.iter().enumerate() {
      if !provided_fields.contains_key(field)
        && struct_def.field_default(idx).is_none()
        && !struct_def.field_types.get(idx).is_some_and(|field_type| {
          matches!(field_type.as_ref(), CalcitTypeAnnotation::Nullable(_, NullableOrigin::Inferred)) || field_type.is_option_type()
        })
      {
        gen_check_warning_code(
          format!(
            "[Error] struct constructor rewrite skipped for `{}`: required field `:{}` is missing at {}/{}",
            struct_def.name, field, file_ns, def_name,
          ),
          "E_STRUCT_MISSING_FIELD",
          file_ns,
          check_warnings,
        );
        return Ok(None);
      }
    }

    // `resolve_type_value` intentionally describes the definition value, but
    // that annotation does not always retain its source path. Keep the
    // already-resolved Import from the call head so JS codegen receives a
    // runtime reference instead of an embedded compiler-only StructDef.
    let struct_ref_node = local_definition_ref(head_form).unwrap_or_else(|| {
      let constructor_path = constructor_definition_path(head_form).or(ns_def_path);
      build_struct_ref_node(&struct_def, constructor_path, file_ns, def_name)
    });
    let mut struct_items: Vec<Calcit> = Vec::with_capacity(struct_def.fields.len() * 2 + 2);
    struct_items.push(Calcit::Proc(CalcitProc::NativeStruct));
    struct_items.push(struct_ref_node);
    // Layout order is not evaluation order. Explicit payloads must retain their
    // source order; runtimes map each tag to its nominal storage slot.
    struct_items.extend(args_items.iter().cloned());
    for (field_idx, field) in struct_def.fields.iter().enumerate() {
      if provided_fields.contains_key(field) {
        continue;
      }
      struct_items.push(Calcit::Tag(field.to_owned()));
      if let Some(default_value) = struct_def.field_default(field_idx) {
        // Declared defaults are literal constants, valid in any namespace.
        struct_items.push(calcit::struct_field_default_code(default_value));
      } else if struct_def
        .field_types
        .get(field_idx)
        .is_some_and(|field_type| field_type.is_option_type())
      {
        // Nominal Option fields use the typed `Option :none` variant when omitted.
        // The caller preprocesses the rewritten constructor, which lowers this call.
        struct_items.push(generated_core_call("Option", vec![Calcit::tag("none")], file_ns));
      } else {
        struct_items.push(Calcit::Nil);
      }
    }

    return Ok(Some(Calcit::from(struct_items)));
  }

  let resolved_enum_definition = match type_info.as_ref() {
    CalcitTypeAnnotation::EnumDef(enum_def) => Some((enum_def.as_ref().clone(), None)),
    other => other.resolve_to_enum_with_ref(),
  };
  if constructor_kind == Some("defenum")
    && let Some((enum_def, ns_def_path)) = resolved_enum_definition
  {
    let Some(first_arg) = args.first() else {
      gen_check_warning_code(
        format!(
          "[Error] enum constructor rewrite skipped: `{}` is missing variant tag at {}/{}",
          brief_type_of_value(head_form),
          file_ns,
          def_name
        ),
        "E_ENUM_CONSTRUCTOR_MISSING_TAG",
        file_ns,
        check_warnings,
      );
      return Ok(None);
    };

    let Calcit::Tag(tag) = first_arg else {
      gen_check_warning_code(
        format!(
          "[Error] enum constructor rewrite skipped for `{}`: first argument should be a variant tag, at {}/{}",
          brief_type_of_value(head_form),
          file_ns,
          def_name,
        ),
        "E_ENUM_CONSTRUCTOR_MISSING_TAG",
        file_ns,
        check_warnings,
      );
      return Ok(None);
    };

    if enum_def.find_variant(tag).is_none() {
      let variants: Vec<&str> = enum_def.variants().iter().map(|v| v.tag.ref_str()).collect();
      gen_check_warning_code(
        format!(
          "[Error] enum `{}` does not have variant `:{}`. Available: [{}], at {}/{}",
          enum_def.name(),
          tag.ref_str(),
          variants.join(", "),
          file_ns,
          def_name,
        ),
        "E_ENUM_TAG_UNKNOWN",
        file_ns,
        check_warnings,
      );
      return Ok(None);
    }

    // Direct `Op :variant` calls reach here with an Import head. Preserve its
    // namespace/definition path: lowering to an embedded enum prototype works
    // in the native evaluator but cannot be emitted as JavaScript.
    let enum_ref_node = local_definition_ref(head_form).unwrap_or_else(|| {
      let constructor_path = constructor_definition_path(head_form).or(ns_def_path);
      build_enum_ref_node(enum_def, constructor_path, file_ns, def_name)
    });
    let mut items: Vec<Calcit> = Vec::with_capacity(args.len() + 1);
    items.push(Calcit::Proc(CalcitProc::NativeNamedEnumNew));
    items.push(enum_ref_node);
    items.extend(args.to_vec());

    return Ok(Some(Calcit::from(items)));
  }

  Ok(None)
}

/// A local definition is referenced through the local itself, so every
/// backend constructs from the runtime definition value the binding holds.
pub(super) fn local_definition_ref(head_form: &Calcit) -> Option<Calcit> {
  matches!(head_form, Calcit::Local(_)).then(|| head_form.to_owned())
}

pub(super) fn constructor_definition_path(head_form: &Calcit) -> Option<(Arc<str>, Arc<str>)> {
  match head_form {
    Calcit::Import(CalcitImport { ns, def, .. }) => Some((ns.clone(), def.clone())),
    _ => None,
  }
}

pub(super) fn data_definition_kind(ns: &str, def: &str) -> Option<&'static str> {
  data_definition_kind_from_code(&program::lookup_def_code(ns, def)?)
}

pub(super) fn data_definition_kind_from_code(code: &Calcit) -> Option<&'static str> {
  // Keep accepting the minimal source markers used while definitions are still
  // bootstrapping; wrapped definitions need the complete nominal resolver.
  if let Calcit::List(items) = code {
    match items.first() {
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defstruct" => return Some("defstruct"),
      Some(Calcit::Symbol { sym, .. }) if sym.as_ref() == "defenum" => return Some("defenum"),
      _ => {}
    }
  }
  match calcit::type_annotation::resolve_type_def_from_code(code)? {
    Calcit::StructDef(_) => Some("defstruct"),
    Calcit::EnumDef(_) => Some("defenum"),
    _ => None,
  }
}

/// detects arguments of top-level functions when possible
pub(super) fn check_fn_marked_args(
  defined_args: &[CalcitArgLabel],
  arg_types: &[Arc<CalcitTypeAnnotation>],
  params: &CalcitList,
  file_ns: &str,
  f_name: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let param_len = defined_args.iter().filter(|arg| matches!(arg, CalcitArgLabel::Idx(_))).count();
  let has_rest = defined_args.iter().any(|arg| matches!(arg, CalcitArgLabel::RestMark));
  let trailing_options = if has_rest {
    0
  } else {
    calcit::trailing_option_arg_count(arg_types, param_len)
  };
  if trailing_options > 0 && (param_len - trailing_options..=param_len).contains(&params.len()) {
    return;
  }

  let mut i = 0;
  let mut j = 0;

  loop {
    let d = defined_args.get(i);
    let r = params.get(j);

    match (d, r) {
      (None, None) => return,
      (_, Some(Calcit::Symbol { sym, .. })) if &**sym == "&" => {
        // dynamic values, can't tell yet
        return;
      }
      (Some(CalcitArgLabel::RestMark), _) => {
        // dynamic args rule, all okay
        return;
      }
      (Some(_), None) => {
        gen_check_warning_code(
          format!("[Error] lack of args in {f_name} `{defined_args:?}` with `{params}`, at {file_ns}/{def_name}"),
          "E_FN_ARITY",
          file_ns,
          check_warnings,
        );
        return;
      }
      (None, Some(_)) => {
        gen_check_warning_code(
          format!("[Error] too many args for {f_name} `{defined_args:?}` with `{params}`, at {file_ns}/{def_name}"),
          "E_FN_ARITY",
          file_ns,
          check_warnings,
        );
        return;
      }
      (Some(_), Some(_)) => {
        i += 1;
        j += 1;
        continue;
      }
    }
  }
}

/// quick path check function without marks
pub(super) fn check_fn_args(
  defined_args: &[u16],
  arg_types: &[Arc<CalcitTypeAnnotation>],
  params: &CalcitList,
  file_ns: &str,
  f_name: &str,
  def_name: &str,
  check_warnings: &RefCell<Vec<LocatedWarning>>,
) {
  let expected_size = defined_args.len();
  let actual_size = params.len();
  let trailing_options = calcit::trailing_option_arg_count(arg_types, expected_size);

  for (idx, item) in params.iter().enumerate() {
    if let Calcit::Syntax(CalcitSyntax::ArgSpread, _) = item {
      if expected_size < (idx + 1) {
        let args = CalcitLocal::display_args(defined_args);
        gen_check_warning_code(
          format!("[Error] expected {expected_size} args in {f_name} `{args}`, got spreading form `{params}`, at {file_ns}/{def_name}"),
          "E_FN_ARITY",
          file_ns,
          check_warnings,
        );
      }
      return; // no need to check
    }
  }

  let accepts_omission = trailing_options > 0 && (expected_size - trailing_options..=expected_size).contains(&actual_size);
  if expected_size != actual_size && !accepts_omission {
    gen_check_warning_code(
      format!("[Error] expected {expected_size} args in {f_name} `{defined_args:?}` with `{params}`, at {file_ns}/{def_name}"),
      "E_FN_ARITY",
      file_ns,
      check_warnings,
    );
  }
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

/// Build a location-free import for a compiler-generated core call.
pub(super) fn core_import(def: &str, file_ns: &str) -> Calcit {
  Calcit::Import(CalcitImport {
    ns: calcit::CORE_NS.into(),
    def: Arc::from(def),
    info: Arc::new(ImportInfo::Core { at_ns: Arc::from(file_ns) }),
    def_id: Some(program::ensure_def_id(calcit::CORE_NS, def).0),
  })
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

/// Store a compiler-generated call in executable list form.
pub(super) fn generated_call(items: Vec<Calcit>) -> Calcit {
  Calcit::from(CalcitList::from(items.as_slice()))
}

/// Build a compiler-generated call to an ordinary core definition.
pub(super) fn generated_core_call(def: &str, args: Vec<Calcit>, file_ns: &str) -> Calcit {
  let mut items = Vec::with_capacity(args.len() + 1);
  items.push(core_import(def, file_ns));
  items.extend(args);
  generated_call(items)
}

/// Build an `if` used only inside a generated specialization.
pub(super) fn generated_if(condition: Calcit, then_branch: Calcit, else_branch: Calcit, file_ns: &str) -> Calcit {
  generated_call(vec![
    Calcit::Syntax(CalcitSyntax::If, Arc::from(file_ns)),
    condition,
    then_branch,
    else_branch,
  ])
}

/// Bind one generated temporary while retaining source evaluation order.
pub(super) fn generated_let(binding: Calcit, value: Calcit, body: Calcit, file_ns: &str) -> Calcit {
  generated_call(vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(file_ns)),
    generated_call(vec![binding, value]),
    body,
  ])
}

/// Lower the strict core `let` macro without executing its small recursive
/// macro body. Invalid binding shapes deliberately keep the general path so
/// the macro retains its established diagnostics.
pub(super) fn try_lower_core_let_macro(args: &CalcitList, file_ns: &str) -> Option<Calcit> {
  let Calcit::List(pairs) = args.first()? else {
    return None;
  };
  if !pairs.iter().all(|pair| {
    matches!(
      pair,
      Calcit::List(binding)
        if binding.is_empty() || (binding.len() == 2 && matches!(binding.first(), Some(Calcit::Symbol { .. })))
    )
  }) {
    return None;
  }

  let core_let = || Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(file_ns));
  let mut body: Vec<Calcit> = args.iter().skip(1).cloned().collect();
  if pairs.is_empty() {
    let mut items = vec![core_let(), Calcit::from(CalcitList::default())];
    items.append(&mut body);
    return Some(Calcit::from(CalcitList::from(items.as_slice())));
  }

  for index in (0..pairs.len()).rev() {
    let mut items = vec![core_let(), pairs[index].to_owned()];
    items.append(&mut body);
    body = vec![Calcit::from(CalcitList::from(items.as_slice()))];
  }
  body.pop()
}

/// Lower the strict core `{}` macro into the internal flat map constructor.
/// Malformed pairs retain the ordinary macro path and its diagnostics.
pub(super) fn try_lower_core_map_macro(args: &CalcitList) -> Option<Calcit> {
  let mut items = vec![Calcit::Proc(CalcitProc::NativeMap)];
  for pair in args.iter() {
    let Calcit::List(pair_items) = pair else {
      return None;
    };
    if pair_items.len() != 2 {
      return None;
    }
    items.extend(pair_items.iter().cloned());
  }
  Some(Calcit::from(CalcitList::from(items.as_slice())))
}

/// Wrap a body in left-to-right generated temporary bindings.
pub(super) fn generated_lets(bindings: Vec<(Calcit, Calcit)>, mut body: Calcit, file_ns: &str) -> Calcit {
  for (binding, value) in bindings.into_iter().rev() {
    body = generated_let(binding, value, body, file_ns);
  }
  body
}

/// Allocate a hygienic local for a generated path expression.
pub(super) fn generated_path_symbol(prefix: &str, file_ns: &str, call_stack: &CallStackList) -> Result<Calcit, CalcitErr> {
  let args = CalcitList::from(&[Calcit::Str(Arc::from(prefix))] as &[Calcit]);
  builtins::syntax::gensym(&args.view(), &CalcitScope::default(), file_ns, call_stack)
}

/// Reprocess a generated specialization without surfacing diagnostics for synthetic guards.
/// Caller expressions have already been preprocessed with the user's warning
/// sink before specialization, so discarding only this second pass avoids
/// compiler-generated `nil?`/`struct?` warnings without hiding source warnings.
pub(super) fn preprocess_generated_specialization(
  expanded: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let generated_warnings = RefCell::new(vec![]);
  let outer = IN_GENERATED_SPECIALIZATION.with(|flag| flag.replace(true));
  let result = preprocess_expr(expanded, scope_defs, scope_types, file_ns, &generated_warnings, call_stack);
  IN_GENERATED_SPECIALIZATION.with(|flag| flag.set(outer));
  result
}

/// A definition compiled on demand while a generated specialization is being
/// preprocessed is user code again: its own diagnostics must not be suppressed
/// (and then lost once the compiled definition is cached).
pub(super) struct OutsideGeneratedSpecialization {
  pub(super) outer_generated: bool,
  pub(super) outer_recheck: bool,
  pub(super) outer_case_verification: bool,
}

impl OutsideGeneratedSpecialization {
  pub(super) fn enter() -> Self {
    Self {
      outer_generated: IN_GENERATED_SPECIALIZATION.with(|flag| flag.replace(false)),
      outer_recheck: IN_LET_LAMBDA_RECHECK.with(|flag| flag.replace(false)),
      outer_case_verification: IN_CASE_BODY_VERIFICATION.with(|flag| flag.replace(false)),
    }
  }
}

impl Drop for OutsideGeneratedSpecialization {
  fn drop(&mut self) {
    IN_GENERATED_SPECIALIZATION.with(|flag| flag.set(self.outer_generated));
    IN_LET_LAMBDA_RECHECK.with(|flag| flag.set(self.outer_recheck));
    IN_CASE_BODY_VERIFICATION.with(|flag| flag.set(self.outer_case_verification));
  }
}

thread_local! {
  /// Locals bound by a lowered `match (data-view …)`. Their `:nil` guard is
  /// compiler-generated; gensym names are unique, so the set only grows.
  pub(super) static DATA_VIEW_GUARD_LOCALS: RefCell<HashSet<Arc<str>>> = RefCell::new(HashSet::new());
}

thread_local! {
  /// Set while a compiler-generated specialization is preprocessed. Its
  /// synthetic guards (such as `nil?` on an Option) are not user code and
  /// must not raise blocking diagnostics.
  pub(super) static IN_GENERATED_SPECIALIZATION: Cell<bool> = const { Cell::new(false) };
  /// Set while `recheck_let_lambda_call` re-preprocesses an already-checked lambda
  /// body under one call's argument types (#1655). Suppresses body-level migration
  /// advisories from leaking into global `ADVISORIES` for polymorphic lambdas.
  pub(super) static IN_LET_LAMBDA_RECHECK: Cell<bool> = const { Cell::new(false) };
}

pub(super) fn generated_optional_value(value: Calcit, file_ns: &str) -> Calcit {
  generated_core_call("Option", vec![Calcit::tag("some"), value], file_ns)
}

pub(super) fn generated_absent_value(file_ns: &str) -> Calcit {
  generated_core_call("Option", vec![Calcit::tag("none")], file_ns)
}

pub(super) fn generated_optional_index_access(
  receiver: Calcit,
  index: Calcit,
  count_proc: CalcitProc,
  nth_proc: CalcitProc,
  check_number: bool,
  file_ns: &str,
) -> Calcit {
  let none = generated_absent_value(file_ns);
  let in_bounds = generated_if(
    generated_call(vec![
      Calcit::Proc(CalcitProc::NativeLessThan),
      index.to_owned(),
      Calcit::Number(0.0),
    ]),
    none.to_owned(),
    generated_if(
      generated_call(vec![
        Calcit::Proc(CalcitProc::NativeLessThan),
        index.to_owned(),
        generated_call(vec![Calcit::Proc(count_proc), receiver.to_owned()]),
      ]),
      generated_optional_nth(nth_proc, receiver, index.to_owned(), file_ns),
      none.to_owned(),
      file_ns,
    ),
    file_ns,
  );
  if check_number {
    generated_if(
      generated_call(vec![Calcit::Proc(CalcitProc::NumberQuestion), index]),
      in_bounds,
      none,
      file_ns,
    )
  } else {
    in_bounds
  }
}

/// Indexed read that yields `Option<T>`. `&str:nth` already returns the nominal
/// Option itself; the unchecked list and enum readers are wrapped in `Option :some`.
pub(super) fn generated_optional_nth(proc: CalcitProc, receiver: Calcit, index: Calcit, file_ns: &str) -> Calcit {
  let value = generated_call(vec![Calcit::Proc(proc), receiver, index]);
  if proc == CalcitProc::NativeStrNth {
    value
  } else {
    generated_optional_value(value, file_ns)
  }
}

pub(super) fn generated_optional_first_access(receiver: Calcit, receiver_type: &CalcitTypeAnnotation, file_ns: &str) -> Option<Calcit> {
  let none = generated_absent_value(file_ns);
  match receiver_type {
    CalcitTypeAnnotation::List(_) => Some(generated_if(
      generated_call(vec![Calcit::Proc(CalcitProc::NativeListEmpty), receiver.to_owned()]),
      none,
      generated_optional_value(
        generated_call(vec![Calcit::Proc(CalcitProc::NativeListNth), receiver, Calcit::Number(0.0)]),
        file_ns,
      ),
      file_ns,
    )),
    // `&str:first` already returns nominal `Option<String>`.
    CalcitTypeAnnotation::String => Some(generated_call(vec![Calcit::Proc(CalcitProc::NativeStrFirst), receiver])),
    value if value.resolve_to_enum().is_some() => Some(generated_if(
      generated_call(vec![
        Calcit::Proc(CalcitProc::NativeLessThan),
        Calcit::Number(0.0),
        generated_call(vec![Calcit::Proc(CalcitProc::NativeEnumCount), receiver.to_owned()]),
      ]),
      generated_optional_value(
        generated_call(vec![Calcit::Proc(CalcitProc::NativeEnumNth), receiver, Calcit::Number(0.0)]),
        file_ns,
      ),
      none,
      file_ns,
    )),
    _ => None,
  }
}

pub(super) fn generated_optional_last_access(
  receiver: Calcit,
  receiver_type: &CalcitTypeAnnotation,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  let none = generated_absent_value(file_ns);
  let (count_proc, nth_proc) = match receiver_type {
    CalcitTypeAnnotation::List(_) => (CalcitProc::NativeListCount, CalcitProc::NativeListNth),
    CalcitTypeAnnotation::String => (CalcitProc::NativeStrCount, CalcitProc::NativeStrNth),
    value if value.resolve_to_enum().is_some() => (CalcitProc::NativeEnumCount, CalcitProc::NativeEnumNth),
    _ => return Ok(None),
  };
  let count = generated_path_symbol("typed_last_count", file_ns, call_stack)?;
  let body = generated_if(
    generated_call(vec![
      Calcit::Proc(CalcitProc::NativeLessThan),
      Calcit::Number(0.0),
      count.to_owned(),
    ]),
    generated_optional_nth(
      nth_proc,
      receiver.to_owned(),
      generated_call(vec![Calcit::Proc(CalcitProc::NativeMinus), count.to_owned(), Calcit::Number(1.0)]),
      file_ns,
    ),
    none,
    file_ns,
  );
  Ok(Some(generated_let(
    count,
    generated_call(vec![Calcit::Proc(count_proc), receiver]),
    body,
    file_ns,
  )))
}

#[cfg(test)]
pub(super) fn try_expand_typed_optional_access_call(
  fn_ns: &str,
  fn_def: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  try_expand_typed_optional_access_call_at(fn_ns, fn_def, args, scope_types, file_ns, call_stack, None)
}

/// Lower Option-returning access once the receiver type selects one concrete
/// collection family. Generated temporaries preserve the source call's
/// left-to-right, exactly-once argument evaluation.
pub(super) fn try_expand_typed_optional_access_call_at(
  fn_ns: &str,
  fn_def: &str,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<Option<Calcit>, CalcitErr> {
  use CalcitTypeAnnotation as T;

  if fn_ns != calcit::CORE_NS {
    return Ok(None);
  }
  let Some(receiver_expr) = args.first() else {
    return Ok(None);
  };
  let Some(receiver_type) = resolve_type_value(receiver_expr, scope_types) else {
    return Ok(None);
  };
  let receiver_type = CalcitTypeAnnotation::expand_schema_alias(&resolve_bound_type_slot_chain(receiver_type));
  // Other indexed reads see a homogeneous tuple as the List it also is.
  let receiver_type = match receiver_type.as_ref() {
    T::Tuple(slots) if fn_def != "nth" => {
      T::homogeneous_tuple_item(slots).map_or_else(|| receiver_type.clone(), |item| Arc::new(T::List(item.clone())))
    }
    _ => receiver_type,
  };

  let sequence_trait = crate::calcit::CalcitTrait::new_reference("calcit.core/Sequence");
  let lookup_trait = crate::calcit::CalcitTrait::new_reference("calcit.core/Lookup");
  let enum_overrides_trait = match fn_def {
    "first" | "last" | "nth" => receiver_type.has_attached_trait_impl(&sequence_trait),
    "get" => receiver_type.has_attached_trait_impl(&lookup_trait),
    _ => false,
  };
  let indexed_procs = match receiver_type.as_ref() {
    T::List(_) => Some((CalcitProc::NativeListCount, CalcitProc::NativeListNth)),
    T::String => Some((CalcitProc::NativeStrCount, CalcitProc::NativeStrNth)),
    value if value.resolve_to_enum().is_some() && !enum_overrides_trait => {
      Some((CalcitProc::NativeEnumCount, CalcitProc::NativeEnumNth))
    }
    _ => None,
  };

  let receiver_is_open = match receiver_type.as_ref() {
    T::Dynamic | T::Custom(_) | T::TypeVar(_) | T::Trait(_) | T::TraitSet(_) | T::TypeSlot(_) => true,
    value @ T::TypeRef(_, _) => value.resolve_to_enum().is_none() && value.resolve_to_struct().is_none(),
    _ => false,
  };

  match (fn_def, args.len(), receiver_type.as_ref()) {
    // A tuple slot is always present, so `nth` reads it directly instead of
    // wrapping it in Option. `&list:nth` checks the literal index.
    ("nth", 2, T::Tuple(slots)) => match type_inference::tuple_literal_index(&args[1], slots.len()) {
      Ok(_) => Ok(Some(generated_call(vec![
        Calcit::Proc(CalcitProc::NativeListNth),
        receiver_expr.to_owned(),
        args[1].to_owned(),
      ]))),
      Err(reason) => Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "`nth` cannot read tuple `{}` at `{}`: {reason}",
          receiver_type.to_brief_string(),
          args[1]
        ),
        "E_TUPLE_INDEX",
        call_stack,
        args[1].get_location().or_else(|| receiver_expr.get_location()).or(call_location),
      )),
    },
    ("get", 2, T::Map(_, _)) => {
      let receiver = generated_path_symbol("typed_get_receiver", file_ns, call_stack)?;
      let key = generated_path_symbol("typed_get_key", file_ns, call_stack)?;
      // `&map:get` returns nominal `Option<V>` and distinguishes an absent key from a nil value.
      let body = generated_call(vec![Calcit::Proc(CalcitProc::NativeMapGet), receiver.to_owned(), key.to_owned()]);
      Ok(Some(generated_lets(
        vec![(receiver, receiver_expr.to_owned()), (key, args[1].to_owned())],
        body,
        file_ns,
      )))
    }
    ("get", 2, _) if indexed_procs.is_some() => {
      let (count_proc, nth_proc) = indexed_procs.expect("guarded indexed procs");
      let receiver = generated_path_symbol("typed_get_receiver", file_ns, call_stack)?;
      let index = generated_path_symbol("typed_get_index", file_ns, call_stack)?;
      let body = generated_optional_index_access(receiver.to_owned(), index.to_owned(), count_proc, nth_proc, true, file_ns);
      Ok(Some(generated_lets(
        vec![(receiver, receiver_expr.to_owned()), (index, args[1].to_owned())],
        body,
        file_ns,
      )))
    }
    ("nth", 2, _) if indexed_procs.is_some() => {
      let (count_proc, nth_proc) = indexed_procs.expect("guarded indexed procs");
      let receiver = generated_path_symbol("typed_nth_receiver", file_ns, call_stack)?;
      let index = generated_path_symbol("typed_nth_index", file_ns, call_stack)?;
      let body = generated_optional_index_access(receiver.to_owned(), index.to_owned(), count_proc, nth_proc, true, file_ns);
      Ok(Some(generated_lets(
        vec![(receiver, receiver_expr.to_owned()), (index, args[1].to_owned())],
        body,
        file_ns,
      )))
    }
    ("first", 1, _) if indexed_procs.is_some() => {
      let receiver = generated_path_symbol("typed_first_receiver", file_ns, call_stack)?;
      let body =
        generated_optional_first_access(receiver.to_owned(), receiver_type.as_ref(), file_ns).expect("guarded typed first receiver");
      Ok(Some(generated_let(receiver, receiver_expr.to_owned(), body, file_ns)))
    }
    ("last", 1, _) if indexed_procs.is_some() => {
      let receiver = generated_path_symbol("typed_last_receiver", file_ns, call_stack)?;
      let body = generated_optional_last_access(receiver.to_owned(), receiver_type.as_ref(), file_ns, call_stack)?
        .expect("guarded typed last receiver");
      Ok(Some(generated_let(receiver, receiver_expr.to_owned(), body, file_ns)))
    }
    // Custom nominal types implementing `Sequence` stay on trait dispatch (`first`/`last`/`nth` delegate to `.first`/`.last`/`.nth`).
    ("first" | "last", 1, _) | ("nth", 2, _) if receiver_type.satisfies_trait_bound(&sequence_trait) => Ok(None),
    // Custom nominal types implementing `Lookup` (and `Lookup`-bounded generics) lower directly to `.get`
    // so they invoke their attached `Lookup` implementation rather than falling through to physical struct field lookup.
    ("get", 2, _)
      if receiver_type.has_attached_trait_impl(&lookup_trait)
        || (matches!(
          receiver_type.as_ref(),
          T::TypeVar(_) | T::Trait(_) | T::TraitSet(_) | T::DynTrait(_)
        ) && receiver_type.satisfies_trait_bound(&lookup_trait)) =>
    {
      Ok(Some(generated_call(vec![
        Calcit::Method(Arc::from("get"), calcit::MethodKind::Invoke(receiver_type)),
        receiver_expr.to_owned(),
        args[1].to_owned(),
      ])))
    }
    ("get", 2, _) if receiver_type.satisfies_trait_bound(&lookup_trait) => Ok(None),
    _ if fn_def == "get"
      && args.len() == 2
      && should_emit_project_source_lint(file_ns)
      && (receiver_type.resolve_to_struct().is_some() || is_anonymous_struct_type(receiver_type.as_ref())) =>
    {
      Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "`get` cannot use statically resolved Struct receiver `{}`; use `(:field value)` so the declared field is checked, or keep the receiver explicitly Dynamic for optional runtime lookup.",
          receiver_type.to_brief_string()
        ),
        "E_STRUCT_FIELD_OPTIONAL_LOOKUP",
        call_stack,
        receiver_expr.get_location().or(call_location),
      ))
    }
    _ if strict_types_enabled()
      && should_emit_project_source_lint(file_ns)
      && matches!((fn_def, args.len()), ("first" | "last", 1) | ("get" | "nth", 2))
      && !receiver_is_open =>
    {
      let supported = if fn_def == "get" {
        "Map<K,V>, List<T>, String, or Enum"
      } else {
        "List<T>, String, or Enum"
      };
      let migration = if fn_def == "get" && receiver_type.resolve_to_struct().is_some() {
        "use `(:field value)` for a Struct field so its declared type is checked"
      } else if matches!(receiver_type.as_ref(), T::Nullable(_, _)) || receiver_type.is_option_type() {
        "narrow or unwrap the optional receiver before access"
      } else if matches!(receiver_type.as_ref(), T::JsObject) {
        "validate or convert the FFI value at its boundary before access"
      } else {
        "convert the value to a supported collection or choose an operation for its concrete type"
      };
      Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "`{fn_def}` cannot use statically resolved receiver `{}`; strict indexed access supports {supported}; {migration}",
          receiver_type.to_brief_string()
        ),
        "E_UNSUPPORTED_INDEXED_RECEIVER",
        call_stack,
        receiver_expr.get_location().or(call_location),
      ))
    }
    _ => Ok(None),
  }
}

/// Preprocess a generated lowering and record its pre-rewrite evidence for the
/// post-lowering validation (#1553). The recorded node is the final one, not
/// the raw expansion, so generated temporaries are already typed.
pub(super) fn preprocess_recorded_lowering(
  origin: post_lowering::RewriteOrigin,
  before: impl FnOnce() -> Calcit,
  expanded: &Calcit,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let lowered = preprocess_generated_specialization(expanded, scope_defs, scope_types, file_ns, call_stack)?;
  post_lowering::record_rewrite(origin, before, &lowered, scope_types, None);
  Ok(lowered)
}

pub(super) fn try_expand_inlined_typed_optional_access(
  call: &Calcit,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<Option<Calcit>, CalcitErr> {
  let Calcit::List(items) = call else {
    return Ok(None);
  };
  let Some(Calcit::Import(CalcitImport { ns, def, .. })) = items.first() else {
    return Ok(None);
  };
  if ns.as_ref() != calcit::CORE_NS || !matches!(def.as_ref(), "get" | "nth" | "first" | "last") {
    return Ok(None);
  }
  try_expand_typed_optional_access_call_at(ns, def, &items.drop_left(), scope_types, file_ns, call_stack, call_location)
}
