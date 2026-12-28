use super::*;

pub(super) fn analyze_def_schema_param_shape(args: &CalcitList) -> ParamShape {
  ParamShape::from_tokens(args.iter().map(|item| match item {
    Calcit::Local(CalcitLocal { sym, .. }) | Calcit::Symbol { sym, .. } if sym.as_ref() == "?" => ParamShapeToken::LegacyOptionalMark,
    Calcit::Syntax(CalcitSyntax::ArgSpread, _) => ParamShapeToken::RestMark,
    _ => ParamShapeToken::Binding,
  }))
}

pub(super) fn find_schema_annotation<T>(
  annotation: &Arc<CalcitTypeAnnotation>,
  path: &str,
  predicate: &mut impl FnMut(&Arc<CalcitTypeAnnotation>, &str) -> Option<T>,
) -> Option<T> {
  find_schema_annotation_with(annotation, path, predicate, &|_| false)
}

pub(in crate::runner) fn find_schema_annotation_with<T>(
  annotation: &Arc<CalcitTypeAnnotation>,
  path: &str,
  predicate: &mut impl FnMut(&Arc<CalcitTypeAnnotation>, &str) -> Option<T>,
  skip_descend: &dyn Fn(&Arc<CalcitTypeAnnotation>) -> bool,
) -> Option<T> {
  if let Some(found) = predicate(annotation, path) {
    return Some(found);
  }
  if skip_descend(annotation) {
    return None;
  }
  match annotation.as_ref() {
    CalcitTypeAnnotation::List(inner) | CalcitTypeAnnotation::Set(inner) | CalcitTypeAnnotation::Ref(inner, _) => {
      find_schema_annotation_with(inner, &format!("{path}.item"), predicate, skip_descend)
    }
    CalcitTypeAnnotation::Variadic(inner) | CalcitTypeAnnotation::Nullable(inner) | CalcitTypeAnnotation::JsPromise(inner) => {
      find_schema_annotation_with(inner, path, predicate, skip_descend)
    }
    CalcitTypeAnnotation::Map(key, value) => find_schema_annotation_with(key, &format!("{path}.key"), predicate, skip_descend)
      .or_else(|| find_schema_annotation_with(value, &format!("{path}.value"), predicate, skip_descend)),
    CalcitTypeAnnotation::Fn(info) => info
      .arg_types
      .iter()
      .enumerate()
      .find_map(|(idx, item)| find_schema_annotation_with(item, &format!("{path}.args.{idx}"), predicate, skip_descend))
      .or_else(|| {
        info
          .rest_type
          .as_ref()
          .and_then(|item| find_schema_annotation_with(item, &format!("{path}.rest"), predicate, skip_descend))
      })
      .or_else(|| find_schema_annotation_with(&info.return_type, &format!("{path}.return"), predicate, skip_descend))
      .or_else(|| {
        info
          .guard
          .as_ref()
          .and_then(|guard| find_schema_annotation_with(guard, &format!("{path}.guard"), predicate, skip_descend))
      })
      .or_else(|| {
        info.cases.iter().enumerate().find_map(|(idx, case)| {
          find_schema_annotation_with(
            &Arc::new(CalcitTypeAnnotation::Fn(Arc::clone(case))),
            &format!("{path}.cases.{idx}"),
            predicate,
            skip_descend,
          )
        })
      }),
    CalcitTypeAnnotation::Macro(signature) => {
      let mut find_contract = |contract: &MacroSyntaxType, contract_path: String| match contract {
        MacroSyntaxType::Expr(semantic) => find_schema_annotation_with(semantic, &contract_path, predicate, skip_descend),
        MacroSyntaxType::Syntax | MacroSyntaxType::SyntaxSymbol | MacroSyntaxType::SyntaxList => None,
      };
      signature
        .required_inputs
        .iter()
        .enumerate()
        .find_map(|(idx, contract)| find_contract(contract, format!("{path}.required.{idx}.expr")))
        .or_else(|| {
          signature
            .optional_inputs
            .iter()
            .enumerate()
            .find_map(|(idx, contract)| find_contract(contract, format!("{path}.optional.{idx}.expr")))
        })
        .or_else(|| {
          signature
            .rest_input
            .as_ref()
            .and_then(|contract| find_contract(contract, format!("{path}.rest.expr")))
        })
        .or_else(|| match &signature.expansion {
          MacroExpansionType::Expr(semantic) | MacroExpansionType::Definition(semantic) => {
            find_schema_annotation_with(semantic, &format!("{path}.expansion"), predicate, skip_descend)
          }
          MacroExpansionType::Dynamic | MacroExpansionType::Declarations => None,
        })
    }
    CalcitTypeAnnotation::Syntax(contract) => match contract.as_ref() {
      MacroSyntaxType::Expr(semantic) => find_schema_annotation_with(semantic, &format!("{path}.expr"), predicate, skip_descend),
      MacroSyntaxType::Syntax | MacroSyntaxType::SyntaxSymbol | MacroSyntaxType::SyntaxList => None,
    },
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => args
      .iter()
      .enumerate()
      .find_map(|(idx, item)| find_schema_annotation_with(item, &format!("{path}.type-arg.{idx}"), predicate, skip_descend)),
    CalcitTypeAnnotation::Tuple(items) => items
      .iter()
      .enumerate()
      .find_map(|(idx, item)| find_schema_annotation_with(item, &format!("{path}.item.{idx}"), predicate, skip_descend)),
    _ => None,
  }
}

pub(super) fn find_bare_container_schema(annotation: &Arc<CalcitTypeAnnotation>, path: &str) -> Option<(String, &'static str)> {
  find_schema_annotation(annotation, path, &mut |candidate, candidate_path| match candidate.as_ref() {
    CalcitTypeAnnotation::List(inner)
      if matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic) && Arc::ptr_eq(inner, &calcit::DYNAMIC_TYPE) =>
    {
      Some((format!("{candidate_path}.item"), "List"))
    }
    CalcitTypeAnnotation::Set(inner)
      if matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic) && Arc::ptr_eq(inner, &calcit::DYNAMIC_TYPE) =>
    {
      Some((format!("{candidate_path}.item"), "Set"))
    }
    CalcitTypeAnnotation::Ref(inner, open_reason)
      if open_reason.0.is_none()
        && matches!(inner.as_ref(), CalcitTypeAnnotation::Dynamic)
        && Arc::ptr_eq(inner, &calcit::DYNAMIC_TYPE) =>
    {
      Some((format!("{candidate_path}.item"), "Ref"))
    }
    CalcitTypeAnnotation::Map(key, _)
      if matches!(key.as_ref(), CalcitTypeAnnotation::Dynamic) && Arc::ptr_eq(key, &calcit::DYNAMIC_TYPE) =>
    {
      Some((format!("{candidate_path}.key"), "Map"))
    }
    CalcitTypeAnnotation::Map(_, value)
      if matches!(value.as_ref(), CalcitTypeAnnotation::Dynamic) && Arc::ptr_eq(value, &calcit::DYNAMIC_TYPE) =>
    {
      Some((format!("{candidate_path}.value"), "Map"))
    }
    _ => None,
  })
}

pub(super) fn find_unbound_type_slot_schema(annotation: &Arc<CalcitTypeAnnotation>, path: &str) -> Option<(String, Arc<str>)> {
  find_schema_annotation(annotation, path, &mut |candidate, candidate_path| match candidate.as_ref() {
    CalcitTypeAnnotation::TypeSlot(name) if calcit::resolve_type_slot(name).is_none() => {
      Some((candidate_path.to_owned(), name.clone()))
    }
    _ => None,
  })
}

#[derive(Debug, PartialEq)]
pub(super) struct UnprovenGenericArgument {
  pub(super) index: usize,
  pub(super) expected: Arc<CalcitTypeAnnotation>,
  pub(super) actual: Option<Arc<CalcitTypeAnnotation>>,
  pub(super) generics: Vec<Arc<str>>,
  pub(super) contradictory: bool,
}

#[derive(Debug, PartialEq)]
pub(super) struct UnprovenSpecializedArgument {
  pub(super) index: usize,
  pub(super) expected: Arc<CalcitTypeAnnotation>,
  pub(super) actual: Arc<CalcitTypeAnnotation>,
}

/// Find an open payload or unknown callable that cannot prove a
/// receiver-specialized input contract.
pub(super) fn find_unproven_specialized_argument(
  expected_types: &[Arc<CalcitTypeAnnotation>],
  args: &CalcitList,
  scope_types: &ScopeTypes,
  requires_callable: bool,
) -> Option<UnprovenSpecializedArgument> {
  let mut bindings = HashMap::new();
  for (index, (arg, expected)) in args.iter().zip(expected_types).enumerate() {
    let Some(actual) = resolve_type_value(arg, scope_types).or_else(|| match arg {
      Calcit::Local(local) => Some(local.type_info.clone()),
      _ => None,
    }) else {
      continue;
    };
    let proof = actual.prove_available_bindings(expected, &mut bindings);
    if matches!(proof, TypeProof::NeedsBoundary(TypeBoundaryReason::Dynamic))
      || requires_callable && matches!(proof, TypeProof::NeedsBoundary(TypeBoundaryReason::UnknownCallable))
    {
      return Some(UnprovenSpecializedArgument {
        index,
        expected: expected.clone(),
        actual,
      });
    }
  }
  None
}

/// Reject specialization without independent payload or callable evidence.
pub(super) fn reject_strict_unproven_specialized_contract(
  head: &Calcit,
  args: &CalcitList,
  expected_types: &[Arc<CalcitTypeAnnotation>],
  requires_callable: bool,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !strict_types_enabled() || !should_emit_project_source_lint(file_ns) {
    return Ok(());
  }
  let Some(UnprovenSpecializedArgument { index, expected, actual }) =
    find_unproven_specialized_argument(expected_types, args, scope_types, requires_callable)
  else {
    return Ok(());
  };
  let argument = args.get(index);
  let argument_offset = usize::from(matches!(head, Calcit::Method(..)));
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "call to `{head}` passes `{}` at argument {}, which cannot prove receiver-specialized contract `{}`; decode or narrow the payload before using concrete capabilities, and provide a complete callback contract for an unknown callable",
      actual.to_brief_string(),
      index + argument_offset + 1,
      expected.to_brief_string(),
    ),
    "E_ERASED_GENERIC_RELATION",
    call_stack,
    argument
      .and_then(|arg| preferred_argument_diagnostic_location(arg, file_ns, head.get_location()))
      .or_else(|| head.get_location()),
  ))
}

/// The accumulator type a fold callback widened an empty seed to, as a
/// callback contract with that type in the accumulator and result slots.
pub(super) fn widened_fold_accumulator(
  is_fold: bool,
  processed: &FingerVec<Calcit>,
  expected: Option<&Arc<CalcitTypeAnnotation>>,
  callback: &Calcit,
  scope_types: &ScopeTypes,
) -> Option<Arc<CalcitTypeAnnotation>> {
  if !is_fold || processed.len() != 3 {
    return None;
  }
  let seed = resolve_type_value(processed.get(2)?, scope_types)?;
  if !type_inference::has_inferred_empty_slot(&seed) {
    return None;
  }
  let CalcitTypeAnnotation::Fn(contract) = expected?.as_ref() else {
    return None;
  };
  let actual = resolve_type_value(callback, scope_types)?;
  let CalcitTypeAnnotation::Fn(actual) = actual.as_ref() else {
    return None;
  };
  let widened = actual.return_type.clone();
  if contract.arg_types.is_empty()
    || widened == seed
    || type_inference::has_inferred_empty_slot(&widened)
    || widened.contains_type_var()
    || !seed.is_proven_for(&widened)
  {
    return None;
  }
  let mut contract = contract.as_ref().clone();
  contract.arg_types[0] = widened.clone();
  contract.return_type = widened;
  Some(Arc::new(CalcitTypeAnnotation::Fn(Arc::new(contract))))
}

pub(super) fn empty_container_has_no_type_evidence(arg: &Calcit, expected: &CalcitTypeAnnotation) -> bool {
  let expects_generic = matches!(expected, CalcitTypeAnnotation::TypeVar(_));
  match (arg, expected) {
    (Calcit::List(values), _) if expects_generic && values.is_empty() => true,
    (Calcit::List(values), _) if expects_generic && values.len() == 1 => matches!(
      values.first(),
      Some(Calcit::Proc(CalcitProc::List | CalcitProc::NativeMap | CalcitProc::Set))
    ),
    (Calcit::Map(values), _) if expects_generic => values.is_empty(),
    (Calcit::Set(values), _) if expects_generic => values.is_empty(),
    (Calcit::List(values), CalcitTypeAnnotation::List(_)) if values.is_empty() => true,
    (Calcit::List(values), CalcitTypeAnnotation::List(_)) if values.len() == 1 => {
      matches!(values.first(), Some(Calcit::Proc(CalcitProc::List)))
    }
    (Calcit::Map(values), CalcitTypeAnnotation::Map(_, _)) => values.is_empty(),
    (Calcit::List(values), CalcitTypeAnnotation::Map(_, _)) if values.len() == 1 => {
      matches!(values.first(), Some(Calcit::Proc(CalcitProc::NativeMap)))
    }
    (Calcit::Set(values), CalcitTypeAnnotation::Set(_)) => values.is_empty(),
    (Calcit::List(values), CalcitTypeAnnotation::Set(_)) if values.len() == 1 => {
      matches!(values.first(), Some(Calcit::Proc(CalcitProc::Set)))
    }
    _ => false,
  }
}

#[cfg(test)]
#[test]
pub(super) fn empty_container_context_preserves_the_container_family() {
  let t = Arc::new(CalcitTypeAnnotation::TypeVar(Arc::from("T")));
  let list = Calcit::from(vec![Calcit::Proc(CalcitProc::List)]);
  let map = Calcit::from(vec![Calcit::Proc(CalcitProc::NativeMap)]);
  let set = Calcit::from(vec![Calcit::Proc(CalcitProc::Set)]);
  let expected_list = CalcitTypeAnnotation::List(t.clone());
  assert!(empty_container_has_no_type_evidence(&list, &expected_list));
  assert!(!empty_container_has_no_type_evidence(&map, &expected_list));
  assert!(!empty_container_has_no_type_evidence(&set, &expected_list));
  assert!(empty_container_has_no_type_evidence(&map, &t));
  let callback = CalcitTypeAnnotation::from_function_parts(vec![t.clone()], t);
  assert!(!empty_container_has_no_type_evidence(&list, &callback));
}

/// Find the first argument whose actual type cannot independently prove its
/// parameter contract. Outside the assertion audit this reports open Dynamic
/// evidence only: narrowing into a generic relation, and narrowing an
/// explicitly open value into a concrete parameter (#1767). Unknown evidence
/// and inference fallbacks stay outside ordinary policy.
/// A bare generic parameter that has no trait bound and occurs in no other
/// argument, rest or return position relates nothing, so it accepts any value
/// like `Dynamic` does; only a shared or bounded generic needs argument evidence.
/// A variadic or rest slot that receives more than one argument relates those
/// arguments to each other, so it is never single-use.
pub(super) fn generic_param_accepts_any_value(
  signature: &CalcitFnTypeAnnotation,
  index: usize,
  arg_count: usize,
  expected: &CalcitTypeAnnotation,
) -> bool {
  let CalcitTypeAnnotation::TypeVar(name) = expected else {
    return false;
  };
  if !signature.generics.iter().any(|generic| generic == name) || signature.where_bounds.iter().any(|bound| &bound.name == name) {
    return false;
  }
  let variadic_slot = signature
    .arg_types
    .last()
    .filter(|last| matches!(last.as_ref(), CalcitTypeAnnotation::Variadic(_)))
    .map(|_| signature.arg_types.len() - 1);
  let spread_start = variadic_slot.unwrap_or(signature.arg_types.len());
  let from_spread = index >= spread_start && (variadic_slot.is_some() || signature.rest_type.is_some());
  if from_spread && arg_count > spread_start + 1 {
    return false;
  }
  let slot = if from_spread { variadic_slot } else { Some(index) };
  let used_elsewhere = signature
    .arg_types
    .iter()
    .enumerate()
    .any(|(other, arg_type)| Some(other) != slot && arg_type.contains_type_var_named(name))
    || (!from_spread && signature.rest_type.as_ref().is_some_and(|rest| rest.contains_type_var_named(name)))
    || signature.return_type.contains_type_var_named(name);
  !used_elsewhere
}

pub(super) fn code_has_explicit_hint_fn(code: &Calcit) -> bool {
  match code {
    Calcit::Thunk(thunk) => code_has_explicit_hint_fn(thunk.get_code()),
    Calcit::List(items) => match items.first().and_then(source_callable_name) {
      Some("quote") => items.get(1).is_some_and(code_has_explicit_hint_fn),
      Some("def") => items.get(2).is_some_and(code_has_explicit_hint_fn),
      Some("fn") => items.iter().skip(2).any(is_source_hint_form),
      _ => items.iter().skip(3).any(is_source_hint_form),
    },
    _ => false,
  }
}

pub(super) fn def_code_has_explicit_hint_fn(ns: &str, def: &str) -> bool {
  program::lookup_def_code(ns, def).is_some_and(|code| code_has_explicit_hint_fn(&code))
}

pub(super) fn fn_signature_declares_open_dynamic_return(signature: &CalcitFnTypeAnnotation) -> bool {
  signature.open_reason.0 != Some(calcit::FnOpenReason::Intrinsic) && contains_dynamic_type(signature.return_type.as_ref())
}

pub(super) fn reads_explicitly_open_local_in_scope(value: &Calcit, bound_open: &HashMap<Arc<str>, bool>) -> bool {
  if bound_open.is_empty() {
    return explicit_open::reads_explicitly_open_local(value);
  }
  match value {
    Calcit::Local(local) => match bound_open.get(&local.sym) {
      Some(is_open) => *is_open,
      None => explicit_open::reads_explicitly_open_local(value),
    },
    Calcit::List(items) => {
      if matches!(
        items.first(),
        Some(Calcit::Syntax(
          CalcitSyntax::Defn | CalcitSyntax::Defmacro | CalcitSyntax::Quote | CalcitSyntax::Quasiquote | CalcitSyntax::HintFn,
          _
        ))
      ) {
        return false;
      }
      if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
        && let Some(Calcit::List(pair)) = items.get(1)
        && pair.len() == 2
        && let (Some(Calcit::Local(local)), Some(init)) = (pair.first(), pair.get(1))
      {
        if reads_explicitly_open_local_in_scope(init, bound_open) {
          return true;
        }
        let mut inner = bound_open.clone();
        inner.insert(local.sym.clone(), false);
        return items.iter().skip(2).any(|expr| reads_explicitly_open_local_in_scope(expr, &inner));
      }
      items.iter().any(|item| reads_explicitly_open_local_in_scope(item, bound_open))
    }
    _ => false,
  }
}

/// Whether `value` is an explicitly open value whose Dynamic payload must be
/// proved/decoded before entering a concrete parameter or proc slot:
/// - reads an explicitly open local or alias bound from one;
/// - propagates through `if` branches and `CoreLet` / `do` / `let` result tails;
/// - calls a non-local `defn`/`fn` or local `Fn` variable declaring an explicit
///   `Fn ... (-> Dynamic)` return type (excluding `:open :intrinsic` adapters).
pub(super) fn is_explicitly_open_expression(value: &Calcit, scope_types: &ScopeTypes) -> bool {
  is_explicitly_open_expression_inner(value, scope_types, &HashMap::new())
}

pub(super) fn is_explicitly_open_expression_inner(
  value: &Calcit,
  scope_types: &ScopeTypes,
  bound_open: &HashMap<Arc<str>, bool>,
) -> bool {
  if let Calcit::Local(_) = value {
    return reads_explicitly_open_local_in_scope(value, bound_open);
  }
  let Calcit::List(items) = value else {
    return false;
  };
  match items.first() {
    Some(Calcit::Syntax(
      CalcitSyntax::Defn | CalcitSyntax::Defmacro | CalcitSyntax::Quote | CalcitSyntax::Quasiquote | CalcitSyntax::HintFn,
      _,
    )) => return false,
    Some(Calcit::Syntax(CalcitSyntax::If, _)) => {
      return items
        .get(2)
        .is_some_and(|branch| is_explicitly_open_expression_inner(branch, scope_types, bound_open))
        || items
          .get(3)
          .is_some_and(|branch| is_explicitly_open_expression_inner(branch, scope_types, bound_open));
    }
    Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) => {
      if items.len() < 3 {
        return false;
      }
      if let Some(Calcit::List(pair)) = items.get(1)
        && pair.len() == 2
        && let (Some(Calcit::Local(local)), Some(init)) = (pair.first(), pair.get(1))
      {
        let init_open =
          contains_dynamic_type(local.type_info.as_ref()) && is_explicitly_open_expression_inner(init, scope_types, bound_open);
        let mut inner_bound = bound_open.clone();
        inner_bound.insert(local.sym.clone(), init_open);
        return items
          .get(items.len() - 1)
          .is_some_and(|tail| is_explicitly_open_expression_inner(tail, scope_types, &inner_bound));
      }
      return items
        .get(items.len() - 1)
        .is_some_and(|tail| is_explicitly_open_expression_inner(tail, scope_types, bound_open));
    }
    Some(Calcit::Import(import)) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "do" => {
      return items.len() >= 2
        && items
          .get(items.len() - 1)
          .is_some_and(|tail| is_explicitly_open_expression_inner(tail, scope_types, bound_open));
    }
    _ => {}
  }
  if reads_explicitly_open_local_in_scope(value, bound_open) {
    return true;
  }
  let Some(callee) = (match items.first() {
    Some(Calcit::Syntax(CalcitSyntax::CallSpread, _)) => items.get(1),
    first => first,
  }) else {
    return false;
  };
  match callee {
    Calcit::Import(import) => {
      let source_schema = program::lookup_def_schema(&import.ns, &import.def);
      if let CalcitTypeAnnotation::Fn(signature) = source_schema.as_ref() {
        return fn_signature_declares_open_dynamic_return(signature);
      }
      if def_code_has_explicit_hint_fn(&import.ns, &import.def)
        && let Some(hint_schema) = program::lookup_codegen_type_hint(&import.ns, &import.def)
        && let CalcitTypeAnnotation::Fn(signature) = hint_schema.as_ref()
      {
        return fn_signature_declares_open_dynamic_return(signature);
      }
      false
    }
    Calcit::Local(local) => {
      let shadowed = bound_open.contains_key(&local.sym);
      if !shadowed && explicit_open::let_lambda(local, scope_types).is_some() {
        return false;
      }
      let fn_type = if shadowed {
        local.type_info.clone()
      } else {
        scope_types.get(&local.sym).cloned().unwrap_or_else(|| local.type_info.clone())
      };
      matches!(fn_type.as_ref(), CalcitTypeAnnotation::Fn(signature) if fn_signature_declares_open_dynamic_return(signature))
    }
    _ => false,
  }
}

pub(super) fn find_unproven_generic_argument(
  signature: &CalcitFnTypeAnnotation,
  args: &CalcitList,
  scope_types: &ScopeTypes,
) -> Option<UnprovenGenericArgument> {
  let audit = REQUIRE_ASSERTION_PROOF.with(Cell::get);
  if args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    return None;
  }
  // Concrete parameters only consult explicitly open evidence: an unannotated
  // local is unknown, and inference fallbacks are not a source choice.
  let explicitly_open = |arg: &Calcit| {
    is_explicitly_open_expression(arg, scope_types)
      && resolve_type_value(arg, scope_types).is_some_and(|actual| contains_dynamic_type(actual.as_ref()))
  };
  if signature.generics.is_empty() && !audit && !args.iter().any(explicitly_open) {
    return None;
  }

  let argument_contracts = args
    .iter()
    .enumerate()
    .filter_map(|(index, arg)| {
      signature
        .arg_types
        .get(index)
        .or_else(|| {
          signature
            .arg_types
            .last()
            .filter(|last| matches!(last.as_ref(), CalcitTypeAnnotation::Variadic(_)))
        })
        .or(signature.rest_type.as_ref())
        .map(|expected| match expected.as_ref() {
          CalcitTypeAnnotation::Variadic(inner) => (index, arg, inner),
          _ => (index, arg, expected),
        })
    })
    .collect::<Vec<_>>();
  let expected_types = argument_contracts
    .iter()
    .map(|(_, _, expected)| (*expected).clone())
    .collect::<Vec<_>>();
  let actual_types = args.iter().map(|arg| resolve_type_value(arg, scope_types)).collect::<Vec<_>>();
  let actual_context = actual_types.iter().flatten().cloned().collect::<Vec<_>>();
  let mut call_proof = scope_types
    .call_type_proof(&signature.generics, &expected_types, &actual_context)
    .with_where_bounds(&signature.where_bounds);
  let resolved_inputs = argument_contracts
    .iter()
    .filter_map(|(index, argument, expected)| {
      let actual = actual_types[*index].clone().or_else(|| match argument {
        Calcit::Local(local) => Some(local.type_info.clone()),
        _ => None,
      })?;
      Some((*argument, actual, *expected))
    })
    .collect::<Vec<_>>();
  type_inference::prepare_generic_call_inputs(
    &mut call_proof,
    &signature.generics,
    &signature.arg_types,
    signature.rest_type.as_ref(),
    resolved_inputs
      .iter()
      .map(|(argument, actual, expected)| (*argument, actual.as_ref(), expected.as_ref())),
  );
  let mut inspect = |index: usize, arg: &Calcit, expected: &Arc<CalcitTypeAnnotation>| {
    if matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic) {
      return None;
    }
    if generic_param_accepts_any_value(signature, index, args.len(), expected.as_ref()) {
      return None;
    }
    if empty_container_has_no_type_evidence(arg, expected.as_ref()) {
      return None;
    }
    // A tag literal is a one-argument getter; ordinary checking types its use
    // on getter receivers. Concrete scalar inputs still reach the proof.
    if matches!(arg, Calcit::Tag(_))
      && matches!(
        expected.as_ref(),
        CalcitTypeAnnotation::Fn(contract) if contract.arg_types.len() == 1
          && matches!(
            contract.arg_types[0].as_ref(),
            CalcitTypeAnnotation::Map(..)
              | CalcitTypeAnnotation::Struct(..)
              | CalcitTypeAnnotation::Dynamic
              | CalcitTypeAnnotation::TypeVar(_)
          )
      )
    {
      return None;
    }
    let generics = signature
      .generics
      .iter()
      .filter(|name| expected.contains_type_var_named(name))
      .cloned()
      .collect::<Vec<_>>();
    let concrete_open_check = generics.is_empty() && !audit;
    let actual = actual_types[index].clone().or_else(|| match arg {
      Calcit::Local(local) if !concrete_open_check => Some(local.type_info.clone()),
      _ => None,
    });
    let Some(actual) = actual else {
      return audit.then(|| UnprovenGenericArgument {
        index,
        expected: expected.clone(),
        actual: None,
        generics,
        contradictory: false,
      });
    };
    // A concrete parameter only needs a proof here when open Dynamic evidence
    // reaches it; other incompatibilities stay with the ordinary checker.
    if concrete_open_check && !explicitly_open(arg) {
      return None;
    }
    let proof = call_proof.prove(&actual, expected);
    // A merged type may lose empty-container evidence. Reuse the independent
    // exit proof for non-generic contracts without reusing pre-mutation aliases.
    if (matches!(proof, TypeProof::NeedsBoundary(_)) || proof.is_mismatch())
      && !expected.contains_type_var()
      && !type_checking::may_rebind_local(arg)
      && type_checking::expression_is_proven_for(arg, expected, scope_types, false)
    {
      return None;
    }
    ((matches!(proof, TypeProof::NeedsBoundary(_)) || audit && proof.is_mismatch())
      && (audit
        || matches!(proof, TypeProof::NeedsBoundary(TypeBoundaryReason::Dynamic))
        || !generics.is_empty() && matches!(proof, TypeProof::NeedsBoundary(TypeBoundaryReason::UnknownCallable))))
    .then(|| {
      let display_expected = if expected.any_component(|node| matches!(node, CalcitTypeAnnotation::AssocType(_, _, _))) {
        call_proof.display_expected(expected)
      } else {
        expected.clone()
      };
      UnprovenGenericArgument {
        index,
        expected: display_expected,
        actual: Some(actual),
        generics,
        contradictory: proof.is_mismatch(),
      }
    })
  };

  for (index, arg, expected) in argument_contracts {
    if let Some(found) = inspect(index, arg, expected) {
      return Some(found);
    }
  }
  None
}

/// Project a single final spread onto a known rest contract for proof only.
/// The source operand is retained once; code generation still sees the original call.
pub(super) fn typed_rest_spread_arguments(
  arg_types: &[Arc<CalcitTypeAnnotation>],
  rest_type: Option<&Arc<CalcitTypeAnnotation>>,
  args: &CalcitList,
) -> Option<(CalcitList, Vec<Arc<CalcitTypeAnnotation>>)> {
  let trailing_rest = arg_types.last().and_then(|annotation| match annotation.as_ref() {
    CalcitTypeAnnotation::Variadic(inner) => Some(inner.clone()),
    _ => None,
  });
  let rest = rest_type.cloned().or_else(|| trailing_rest.clone())?;
  let fixed_count = arg_types.len() - usize::from(trailing_rest.is_some());
  let spread_index = args
    .iter()
    .position(|argument| matches!(argument, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))?;
  // Unknown length must never satisfy a missing fixed parameter, consume a
  // later argument, or make the position of another spread ambiguous.
  if spread_index < fixed_count || args.len() != spread_index + 2 {
    return None;
  }
  let mut expected_types = arg_types[..fixed_count].to_vec();
  // Explicit rest arguments obey the same element contract as the final list.
  expected_types.extend(std::iter::repeat_n(rest.clone(), spread_index - fixed_count));
  expected_types.push(Arc::new(CalcitTypeAnnotation::List(rest)));
  let mut projected = args.iter().take(spread_index).cloned().collect::<Vec<_>>();
  projected.push(args.get(spread_index + 1)?.clone());
  Some((CalcitList::from(projected.as_slice()), expected_types))
}

pub(super) fn typed_rest_spread_contract(
  signature: &CalcitFnTypeAnnotation,
  args: &CalcitList,
) -> Option<(CalcitList, CalcitFnTypeAnnotation)> {
  let (projected, expected_types) = typed_rest_spread_arguments(&signature.arg_types, signature.rest_type.as_ref(), args)?;
  let mut contract = signature.clone();
  contract.arg_types = expected_types;
  contract.rest_type = None;
  Some((projected, contract))
}

/// Share proof-only argument expansion without rewriting executable operands.
pub(super) fn expanded_call_contract<'a>(
  signature: &CalcitFnTypeAnnotation,
  args: &'a CalcitList,
) -> Result<(CalcitList, CalcitFnTypeAnnotation), Option<&'a Calcit>> {
  match type_inference::expand_literal_call_arguments(args) {
    Ok(expanded) => Ok((expanded, signature.clone())),
    Err(operand) => typed_rest_spread_contract(signature, args).ok_or(operand),
  }
}

/// A registered host proc (such as `&call-dylib-edn`) declares arity in its
/// descriptor but no element contract: the equivalent fixed-arity call is
/// accepted without item proof, so its spread form must not be stricter.
/// Arity is proven only when the explicit leading arguments already satisfy
/// the minimum and the proc has no maximum; the single trailing spread
/// operand must be statically a List. Unknown or open operands, missing fixed
/// arguments and bounded procs stay reviewable.
pub(super) fn registered_rest_spread_call_is_proven(name: &str, arguments: &[Calcit]) -> bool {
  let Some(descriptor) = builtins::registered_proc_descriptor(name) else {
    return false;
  };
  let Some(spread_index) = arguments
    .iter()
    .position(|argument| matches!(argument, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  else {
    return false;
  };
  if descriptor.arity_max.is_some() || spread_index < descriptor.arity_min || arguments.len() != spread_index + 2 {
    return false;
  }
  arguments[spread_index + 1..].iter().all(|operand| {
    type_inference::infer_static_type_from_expr(operand)
      .is_some_and(|annotation| matches!(annotation.as_ref(), CalcitTypeAnnotation::List(_)))
  })
}

/// Recognize an already-valid rest spread without authorizing a source rewrite.
/// Reuse the audit's projection and ordinary type proof; unknown callees,
/// optional fixed parameters and unproved trait obligations remain reviewable.
pub fn typed_rest_spread_call_is_proven(processed: &Calcit) -> bool {
  let Calcit::List(call) = processed else { return false };
  if !matches!(call.first(), Some(Calcit::Syntax(CalcitSyntax::CallSpread, _))) {
    return false;
  }
  if let Some(Calcit::Registered(name)) = call.get(1) {
    return registered_rest_spread_call_is_proven(name, &call.iter().skip(2).cloned().collect::<Vec<_>>());
  }
  let Some(callable) = call.get(1) else { return false };
  let mut arguments = call.iter().skip(2).cloned().collect::<Vec<_>>();
  let signature = if matches!(callable, Calcit::Proc(CalcitProc::NativeTraitCall)) {
    let inner = CalcitList::from(call.iter().skip(1).cloned().collect::<Vec<_>>().as_slice());
    let Some(signature) = type_inference::lowered_trait_method_signature(&inner, &ScopeTypes::new()) else {
      return false;
    };
    arguments.drain(..2);
    signature
  } else {
    let Some(signature) = type_inference::method_call_signature(callable, &CalcitList::from(arguments.as_slice()), &ScopeTypes::new())
      .or_else(|| type_inference::infer_static_type_from_expr(callable).and_then(|annotation| annotation.resolve_to_nonoptional_fn()))
    else {
      return false;
    };
    signature
  };
  if signature.fn_kind != SchemaKind::Fn || !signature.where_bounds.is_empty() {
    return false;
  }
  let Some((projected, contract)) = typed_rest_spread_contract(&signature, &CalcitList::from(arguments.as_slice())) else {
    return false;
  };
  let mut bindings = HashMap::new();
  projected.iter().zip(&contract.arg_types).all(|(argument, expected)| {
    type_inference::infer_static_type_from_expr(argument)
      .is_some_and(|actual| actual.prove_with_bindings(expected, &mut bindings).is_proven())
  })
}

/// Locate a call argument in source. A processed nested call may lose its
/// head location after lowering, so derive the list coordinate from a located
/// operand. Derived coordinates must stay in the caller's definition: operands
/// introduced by macro expansion carry the macro's own location.
pub(super) fn source_argument_location(argument: &Calcit, owner: Option<&NodeLocation>) -> Option<NodeLocation> {
  if let Some(location) = argument.get_location() {
    return Some(location);
  }
  let Calcit::List(items) = argument else {
    return None;
  };
  let owner = owner?;
  let same_definition = |location: &NodeLocation| location.ns == owner.ns && location.def == owner.def;
  derive_list_call_expr_location(items).filter(same_definition).or_else(|| {
    items.iter().find_map(|item| {
      let location = source_argument_location(item, Some(owner)).filter(same_definition)?;
      let mut coord = (*location.coord).clone();
      coord.pop()?;
      Some(NodeLocation::new(location.ns, location.def, Arc::from(coord)))
    })
  })
}

fn resolve_schema_argument_diagnostic_location(
  argument: Option<&Calcit>,
  head: &Calcit,
  file_ns: &str,
  call_location: Option<NodeLocation>,
) -> Option<NodeLocation> {
  let head_or_call = head.get_location().or_else(|| call_location.clone());
  if let Some(arg) = argument {
    if let Some(owner) = head_or_call.as_ref().filter(|loc| is_caller_owned_source_location(loc, file_ns))
      && let Some(loc) = source_argument_location(arg, Some(owner))
      && is_caller_owned_source_location(&loc, file_ns)
    {
      return Some(loc);
    }
    if let Some(loc) = find_caller_argument_location(arg, file_ns) {
      return Some(loc);
    }
  }
  if let Some(loc) = head_or_call.as_ref().filter(|loc| is_caller_owned_source_location(loc, file_ns)) {
    return Some(loc.clone());
  }
  argument
    .and_then(|arg| source_argument_location(arg, head_or_call.as_ref()))
    .or(head_or_call)
}

/// A variant payload is a concrete parameter of its constructor. Apply the
/// shared call-argument proof so open Dynamic evidence cannot become a closed
/// payload such as `EdnValue :number` without decoding or narrowing first.
pub(super) fn reject_strict_unproven_enum_payload(
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  let (Some(enum_arg), Some(Calcit::Tag(tag))) = (args.first(), args.get(1)) else {
    return Ok(());
  };
  let Some(enum_def) = type_inference::resolve_enum_value(enum_arg, scope_types) else {
    return Ok(());
  };
  let Some(variant) = enum_def.find_variant_by_name(tag.ref_str()) else {
    return Ok(());
  };
  let payloads = CalcitList::from(args.iter().skip(2).cloned().collect::<Vec<_>>().as_slice());
  if variant.payload_types().len() != payloads.len() {
    return Ok(());
  }
  // The audit proves the actual constructor payload contract, not just the
  // builtin's open transport signature. Ordinary open-value policy is unchanged.
  if !REQUIRE_ASSERTION_PROOF.with(Cell::get)
    && !payloads.iter().any(|payload| {
      is_explicitly_open_expression(payload, scope_types)
        && resolve_type_value(payload, scope_types).is_some_and(|actual| contains_dynamic_type(actual.as_ref()))
    })
  {
    return Ok(());
  }
  let payload_types = variant
    .payload_types()
    .iter()
    .map(|payload| resolve_enum_payload_type(&enum_def, payload.clone()))
    .collect();
  let CalcitTypeAnnotation::Fn(mut signature) = CalcitTypeAnnotation::from_function_parts(payload_types, calcit::DYNAMIC_TYPE.clone())
  else {
    unreachable!("function parts produce a function signature")
  };
  // Enum parameters are bound by the payloads, like a generic constructor.
  Arc::make_mut(&mut signature).generics = Arc::new(enum_def.generics().to_vec());
  // A display-only head for the lowered constructor. A rewritten constructor
  // has no head coordinate; its located payload names the enclosing
  // definition, so derived payload locations stay attributable to it.
  let owner = call_location
    .clone()
    .or_else(|| payloads.iter().find_map(|payload| find_calcit_location_matching(payload, |_| true)));
  let head = Calcit::Symbol {
    sym: Arc::from(format!("{} :{}", enum_def.name(), tag.ref_str())),
    info: Arc::new(CalcitSymbolInfo {
      at_ns: owner.as_ref().map_or_else(|| Arc::from(file_ns), |location| location.ns.clone()),
      at_def: owner.as_ref().map_or_else(|| Arc::from(""), |location| location.def.clone()),
    }),
    location: call_location.as_ref().map(|location| location.coord.clone()),
  };
  reject_strict_unproven_generic_relation(&head, &payloads, &signature, scope_types, file_ns, call_stack, call_location)
}

pub(super) fn reject_strict_unproven_generic_relation(
  head: &Calcit,
  args: &CalcitList,
  signature: &CalcitFnTypeAnnotation,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
  call_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  let audit = REQUIRE_ASSERTION_PROOF.with(Cell::get);
  if !audit && (!strict_types_enabled() || !should_emit_project_source_lint(file_ns)) {
    return Ok(());
  }
  // A tuple slot read is proved by its literal index, and every tuple is
  // countable (see `check_proc_arg_types`).
  let tuple_operation = match head {
    Calcit::Proc(CalcitProc::NativeListNth | CalcitProc::NativeListCount) => true,
    Calcit::Method(name, calcit::MethodKind::Invoke(_)) => name.as_ref() == "count",
    _ => false,
  };
  if tuple_operation
    && args
      .first()
      .and_then(|receiver| resolve_type_value(receiver, scope_types))
      .is_some_and(|receiver| {
        matches!(
          CalcitTypeAnnotation::expand_schema_alias(&receiver).as_ref(),
          CalcitTypeAnnotation::Tuple(_)
        )
      })
  {
    return Ok(());
  }
  let selected_case = if !signature.cases.is_empty() {
    let callee_ns = match head {
      Calcit::Fn { info, .. } => info.def_ns.as_ref(),
      Calcit::Import(import) => import.ns.as_ref(),
      _ => file_ns,
    };
    select_fn_case(signature, callee_ns, args, scope_types)
  } else {
    None
  };
  let signature = selected_case.as_deref().unwrap_or(signature);
  let expanded_contract = if args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _))) {
    match expanded_call_contract(signature, args) {
      Ok(contract) => Some(contract),
      Err(operand) if audit => {
        return Err(CalcitErr::use_msg_stack_location_with_code(
          CalcitErrKind::Type,
          format!(
            "call to `{head}` cannot independently prove spread arguments without a statically available argument list; expose the fixed arguments or review the open call boundary"
          ),
          "E_CALL_ARGUMENT_UNPROVEN",
          call_stack,
          resolve_schema_argument_diagnostic_location(operand, head, file_ns, call_location),
        ));
      }
      Err(_) => None,
    }
  } else {
    None
  };
  let (args, signature) = expanded_contract
    .as_ref()
    .map(|(args, signature)| (args, signature))
    .unwrap_or((args, signature));
  // Collection construction transports values; prove against the independently
  // inferred common element types, not a homogeneous T chosen by the first item.
  // A heterogeneous/open collection stays open at its later concrete sink.
  let storage_signature = if audit && matches!(head, Calcit::Proc(CalcitProc::List | CalcitProc::Set | CalcitProc::NativeMap)) {
    let form = Calcit::from(args.push_left(head.to_owned()));
    resolve_type_value(&form, scope_types).and_then(|inferred| {
      let types = match inferred.as_ref() {
        CalcitTypeAnnotation::List(inner) | CalcitTypeAnnotation::Set(inner) => vec![inner.clone(); args.len()],
        CalcitTypeAnnotation::Tuple(slots) if slots.len() == args.len() => slots.to_vec(),
        CalcitTypeAnnotation::Map(key, value) => (0..args.len())
          .map(|index| if index % 2 == 0 { key.clone() } else { value.clone() })
          .collect(),
        _ => return None,
      };
      let mut contract = signature.clone();
      contract.arg_types = types;
      contract.rest_type = None;
      Some(contract)
    })
  } else {
    None
  };
  let signature = storage_signature.as_ref().unwrap_or(signature);
  let Some(UnprovenGenericArgument {
    index,
    expected,
    actual,
    generics,
    contradictory,
  }) = find_unproven_generic_argument(signature, args, scope_types)
  else {
    return Ok(());
  };
  let names = generics
    .iter()
    .map(|name| format!("`'{}`", crate::calcit::type_annotation::source_type_variable(name)))
    .collect::<Vec<_>>()
    .join(", ");
  let actual_name = actual
    .as_ref()
    .map(|actual| actual.to_brief_string())
    .unwrap_or_else(|| "unknown".to_owned());
  let argument = args.get(index);
  if contradictory {
    let mut message = format!(
      "call to `{head}` has an argument type mismatch at argument {}: expected `{}`, got `{actual_name}`",
      index + 1,
      expected.to_brief_string()
    );
    let effect_mismatch = actual
      .as_deref()
      .and_then(|actual_type| type_checking::callback_effect_mismatch_for_call(expected.as_ref(), actual_type, head, index + 1));
    if let Some(mismatch) = &effect_mismatch {
      type_checking::append_callback_effect_mismatch_message(&mut message, mismatch);
    }
    let mut error = CalcitErr::use_msg_stack_location_with_code(
      CalcitErrKind::Type,
      message,
      "E_FN_ARG_TYPE_MISMATCH",
      call_stack,
      resolve_schema_argument_diagnostic_location(argument, head, file_ns, call_location),
    );
    if let Some(mismatch) = effect_mismatch {
      error.hint = Some(mismatch.hint.into_boxed_str());
    }
    return Err(error);
  }
  // Without a generic relation the open value meets a concrete parameter
  // contract directly; report it with the shared call-argument proof code.
  let concrete_open = !audit && generics.is_empty();
  let mut error = CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    if concrete_open {
      format!(
        "call to `{head}` passes open `{actual_name}` at argument {}, which has no proof for concrete parameter `{}`; decode, narrow, or check the value before this call instead of relying on the callee contract",
        index + 1,
        expected.to_brief_string(),
      )
    } else if audit {
      format!(
        "call to `{head}` has no independent argument proof at argument {}: expected `{}`, got `{actual_name}`; a callee return declaration cannot validate its input; decode or narrow before this call",
        index + 1,
        expected.to_brief_string(),
      )
    } else {
      format!(
        "call to `{head}` passes `{}` at argument {}, which cannot satisfy generic relation {names} required by `{}` without narrowing an open Dynamic binding; decode or narrow the value before using concrete capabilities",
        actual_name,
        index + 1,
        expected.to_brief_string(),
      )
    },
    if audit || concrete_open {
      "E_CALL_ARGUMENT_UNPROVEN"
    } else {
      "E_ERASED_GENERIC_RELATION"
    },
    call_stack,
    resolve_schema_argument_diagnostic_location(argument, head, file_ns, call_location),
  );
  if audit && let CalcitTypeAnnotation::Fn(contract) = expected.as_ref() {
    let mut features = contract
      .features
      .iter()
      .map(|feature| feature.ref_str())
      .filter(|feature| *feature != calcit::type_annotation::ASYNC_INVOCATION_FEATURE)
      .collect::<Vec<_>>();
    features.sort_unstable();
    error.hint = Some(format!(
      "Expected callable: {}; rest: {}; declared features: [{}]. Features describe the declared boundary; this diagnostic grants none. Review the source argument before its signature was erased, not just fn? at runtime.",
      expected.to_brief_string(),
      contract.rest_type.as_ref().map(|rest| rest.to_brief_string()).unwrap_or_else(|| "none".to_owned()),
      features.join(", "),
    ).into_boxed_str());
  }
  Err(if let Some(argument) = argument {
    proof_provenance::attach(error, argument, scope_types)
  } else {
    error
  })
}

pub(super) fn contains_nominal_contract(annotation: &CalcitTypeAnnotation) -> bool {
  fn walk(annotation: &CalcitTypeAnnotation, resolving_slots: &mut HashSet<Arc<str>>) -> bool {
    if let CalcitTypeAnnotation::TypeSlot(name) = annotation {
      if !resolving_slots.insert(name.clone()) {
        return true;
      }
      let contains_nominal = calcit::resolve_type_slot(name).is_some_and(|resolved| walk(resolved.as_ref(), resolving_slots));
      resolving_slots.remove(name);
      return contains_nominal;
    }
    if annotation.resolve_to_struct_with_ref().is_some() || annotation.resolve_to_enum().is_some() {
      return true;
    }
    match annotation {
      CalcitTypeAnnotation::List(inner)
      | CalcitTypeAnnotation::Set(inner)
      | CalcitTypeAnnotation::Ref(inner, _)
      | CalcitTypeAnnotation::Nullable(inner)
      | CalcitTypeAnnotation::JsPromise(inner)
      | CalcitTypeAnnotation::Variadic(inner) => walk(inner.as_ref(), resolving_slots),
      CalcitTypeAnnotation::Map(key, value) => walk(key.as_ref(), resolving_slots) || walk(value.as_ref(), resolving_slots),
      CalcitTypeAnnotation::TypeRef(_, args) => args.iter().any(|arg| walk(arg.as_ref(), resolving_slots)),
      CalcitTypeAnnotation::Fn(signature) => {
        signature.arg_types.iter().any(|arg| walk(arg.as_ref(), resolving_slots))
          || signature
            .rest_type
            .as_ref()
            .is_some_and(|rest| walk(rest.as_ref(), resolving_slots))
          || walk(signature.return_type.as_ref(), resolving_slots)
      }
      _ => false,
    }
  }

  walk(annotation, &mut HashSet::new())
}

pub(super) fn dynamic_erases_nominal_contract(actual: &CalcitTypeAnnotation, expected: &CalcitTypeAnnotation) -> bool {
  if matches!(actual, CalcitTypeAnnotation::Dynamic) {
    return contains_nominal_contract(expected);
  }
  match (actual, expected) {
    (CalcitTypeAnnotation::List(actual), CalcitTypeAnnotation::List(expected))
    | (CalcitTypeAnnotation::Set(actual), CalcitTypeAnnotation::Set(expected))
    | (CalcitTypeAnnotation::Ref(actual, _), CalcitTypeAnnotation::Ref(expected, _))
    | (CalcitTypeAnnotation::Nullable(actual), CalcitTypeAnnotation::Nullable(expected))
    | (CalcitTypeAnnotation::JsPromise(actual), CalcitTypeAnnotation::JsPromise(expected))
    | (CalcitTypeAnnotation::Variadic(actual), CalcitTypeAnnotation::Variadic(expected)) => {
      dynamic_erases_nominal_contract(actual.as_ref(), expected.as_ref())
    }
    (CalcitTypeAnnotation::Map(actual_key, actual_value), CalcitTypeAnnotation::Map(expected_key, expected_value)) => {
      dynamic_erases_nominal_contract(actual_key.as_ref(), expected_key.as_ref())
        || dynamic_erases_nominal_contract(actual_value.as_ref(), expected_value.as_ref())
    }
    (CalcitTypeAnnotation::Struct(actual_def, actual_args), CalcitTypeAnnotation::Struct(expected_def, expected_args))
      if actual_def == expected_def && actual_args.len() == expected_args.len() =>
    {
      actual_args
        .iter()
        .zip(expected_args.iter())
        .any(|(actual, expected)| dynamic_erases_nominal_contract(actual.as_ref(), expected.as_ref()))
    }
    (CalcitTypeAnnotation::Enum(actual_def, actual_args), CalcitTypeAnnotation::Enum(expected_def, expected_args))
      if actual_def == expected_def && actual_args.len() == expected_args.len() =>
    {
      actual_args
        .iter()
        .zip(expected_args.iter())
        .any(|(actual, expected)| dynamic_erases_nominal_contract(actual.as_ref(), expected.as_ref()))
    }
    (CalcitTypeAnnotation::TypeRef(actual_name, actual_args), CalcitTypeAnnotation::TypeRef(expected_name, expected_args))
      if actual_name == expected_name && actual_args.len() == expected_args.len() =>
    {
      actual_args
        .iter()
        .zip(expected_args.iter())
        .any(|(actual, expected)| dynamic_erases_nominal_contract(actual.as_ref(), expected.as_ref()))
    }
    // Parameters are contravariant: the caller of the expected callback supplies
    // values of the expected parameter type, and they flow into the actual
    // function's parameter. Accepting Dynamic there is safe; a Dynamic expected
    // parameter flowing into a nominal actual parameter is the erasing direction.
    // Positions pair fixed parameters first and fall back to the rest type, so a
    // rest-only callback is checked against a fixed slot as well.
    (CalcitTypeAnnotation::Fn(actual), CalcitTypeAnnotation::Fn(expected)) => {
      (0..actual.arg_types.len().max(expected.arg_types.len())).any(|index| {
        let actual = actual.arg_types.get(index).or(actual.rest_type.as_ref());
        let expected = expected.arg_types.get(index).or(expected.rest_type.as_ref());
        actual
          .zip(expected)
          .is_some_and(|(actual, expected)| dynamic_erases_nominal_contract(expected.as_ref(), actual.as_ref()))
      }) || match (actual.rest_type.as_ref(), expected.rest_type.as_ref()) {
        (Some(actual), Some(expected)) => dynamic_erases_nominal_contract(expected.as_ref(), actual.as_ref()),
        _ => false,
      } || dynamic_erases_nominal_contract(actual.return_type.as_ref(), expected.return_type.as_ref())
    }
    _ => false,
  }
}

pub fn contains_dynamic_type(annotation: &CalcitTypeAnnotation) -> bool {
  annotation.contains_dynamic()
}

pub(super) fn resolve_strict_boundary_argument_type(arg: &Calcit, scope_types: &ScopeTypes) -> Option<Arc<CalcitTypeAnnotation>> {
  let Calcit::List(items) = arg else {
    return resolve_type_value(arg, scope_types);
  };
  let declared_schema = match items.first() {
    Some(Calcit::Import(CalcitImport { ns, def, .. })) => Some(program::lookup_def_schema(ns, def)),
    Some(Calcit::Fn { info, .. }) => Some(program::lookup_def_schema(&info.def_ns, &info.name)),
    Some(Calcit::Symbol { sym, info, .. }) => Some(program::lookup_def_schema(&info.at_ns, sym)),
    _ => None,
  };
  if let Some(schema) = declared_schema
    && !crate::snapshot::schema_annotation_is_missing(&schema)
    && let CalcitTypeAnnotation::Fn(signature) = schema.as_ref()
    && matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    return Some(signature.return_type.clone());
  }
  resolve_type_value(arg, scope_types)
}

pub(super) fn reject_strict_dynamic_nominal_argument(
  head: &Calcit,
  args: &CalcitList,
  signature: &CalcitFnTypeAnnotation,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  if !strict_types_enabled() || !should_emit_project_source_lint(file_ns) {
    return Ok(());
  }

  let mut expected_types = signature.arg_types.iter().collect::<Vec<_>>();
  if let Some(rest) = signature.rest_type.as_ref() {
    expected_types.extend(std::iter::repeat_n(rest, args.len().saturating_sub(expected_types.len())));
  }
  let actual_types = args
    .iter()
    .map(|arg| resolve_strict_boundary_argument_type(arg, scope_types))
    .collect::<Vec<_>>();
  let mut bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
  for (actual, expected) in actual_types.iter().zip(expected_types.iter()) {
    if let Some(actual) = actual
      && !contains_dynamic_type(actual.as_ref())
      && expected.contains_type_var()
    {
      let mut candidate = bindings.clone();
      if actual.as_ref().prove_with_bindings(expected.as_ref(), &mut candidate).is_proven() {
        bindings = candidate;
      }
    }
  }
  for (index, ((arg, actual), expected)) in args.iter().zip(actual_types).zip(expected_types).enumerate() {
    let Some(actual) = actual else { continue };
    let resolved_expected = expected.substitute_type_vars(&bindings);
    if !empty_container_has_no_type_evidence(arg, resolved_expected.as_ref())
      && dynamic_erases_nominal_contract(actual.as_ref(), resolved_expected.as_ref())
    {
      return Err(CalcitErr::use_msg_stack_location_with_code(
        CalcitErrKind::Type,
        format!(
          "call to `{head}` passes open `{}` data at argument {} into closed nominal contract `{}`; decode JSON/Cirru EDN with `parse-cirru-edn-as` or `try-parse-cirru-edn-as`, decode an evaluated host value with `decode-map-as` or `try-decode-map-as`, or validate and narrow it inside a typed FFI adapter before this call",
          actual.describe(),
          index + 1,
          resolved_expected.describe(),
        ),
        "E_CALL_ARGUMENT_UNPROVEN",
        call_stack,
        preferred_argument_diagnostic_location(arg, file_ns, head.get_location()),
      ));
    }
  }
  Ok(())
}

pub(super) fn effective_user_call_schema(info: &CalcitFn) -> Arc<CalcitFnTypeAnnotation> {
  let runtime = CalcitTypeAnnotation::from_calcit_fn(info);
  let declared = program::lookup_def_schema(&info.def_ns, &info.name);
  let schema = if matches!(declared.as_ref(), CalcitTypeAnnotation::Fn(_)) {
    declared
  } else if let Some(generated) = generated_callable_schema(&info.def_ns, &info.name) {
    generated
  } else {
    Arc::new(runtime.clone())
  };
  let qualified = resolve_namespace_type_refs_for_body(schema, &info.def_ns);
  let CalcitTypeAnnotation::Fn(signature) = qualified.as_ref() else {
    unreachable!("CalcitTypeAnnotation::from_calcit_fn always returns Fn")
  };
  // A declaration supplies types, while lexical parameters supply call bounds
  // (including legacy `?`, which is not encoded by ordinary argument types).
  let CalcitTypeAnnotation::Fn(runtime) = runtime else {
    unreachable!()
  };
  let mut effective = signature.clone();
  if effective.runtime_arity != runtime.runtime_arity {
    Arc::make_mut(&mut effective).runtime_arity = runtime.runtime_arity;
  }
  effective
}

/// A compiler-generated callable has no source entry; its stored contract
/// (e.g. the trait method type of a synthesized nominal impl callable) keeps
/// the generics that its rebuilt parameter list cannot express.
pub(super) fn generated_callable_schema(ns: &str, def: &str) -> Option<Arc<CalcitTypeAnnotation>> {
  if program::has_def_code(ns, def) {
    return None;
  }
  program::lookup_compiled_def(ns, def)
    .map(|compiled| compiled.schema)
    .filter(|schema| matches!(schema.as_ref(), CalcitTypeAnnotation::Fn(_)))
}

pub(super) fn call_stack_contains_macro(call_stack: &CallStackList) -> bool {
  call_stack.as_list().iter().any(|frame| matches!(frame.kind, StackKind::Macro))
}

pub(super) fn inferred_helper_contract_is_closed(schema: &Arc<CalcitTypeAnnotation>) -> bool {
  find_schema_annotation(schema, "schema", &mut |annotation, _| {
    matches!(
      annotation.as_ref(),
      CalcitTypeAnnotation::Dynamic
        | CalcitTypeAnnotation::DynFn
        | CalcitTypeAnnotation::TypeVar(_)
        | CalcitTypeAnnotation::TypeSlot(_)
        | CalcitTypeAnnotation::Union(_)
        | CalcitTypeAnnotation::TraitDef(_)
        | CalcitTypeAnnotation::ImplDef(_)
        | CalcitTypeAnnotation::OpenFamily(_)
    )
    .then_some(())
  })
  .is_none()
    && schema.prove_with_bindings(schema, &mut HashMap::new()).is_proven()
}

pub(super) fn body_contains_recur(expr: &Calcit) -> bool {
  match expr {
    Calcit::Recur(_) | Calcit::Proc(CalcitProc::Recur) => true,
    Calcit::Import(import) if import.ns.as_ref() == calcit::CORE_NS && import.def.as_ref() == "recur" => true,
    Calcit::List(items)
      if matches!(
        items.first(),
        Some(Calcit::Syntax(
          CalcitSyntax::Defn
            | CalcitSyntax::Defmacro
            | CalcitSyntax::DefWasmExport
            | CalcitSyntax::DefWasmImport
            | CalcitSyntax::Quote
            | CalcitSyntax::Quasiquote,
          _
        ))
      ) =>
    {
      false
    }
    Calcit::List(items) => items.iter().any(body_contains_recur),
    _ => false,
  }
}

pub(super) fn helper_body_has_recursive_edge(body: &Calcit) -> bool {
  let deps = program::collect_compiled_deps(body);
  let cyclic = session::with_session(|s| {
    s.flags
      .preprocess_compile_guard
      .borrow()
      .iter()
      .any(|(ns, def)| program::lookup_def_id(ns, def).is_some_and(|id| deps.contains(&id)))
  });
  cyclic || body_contains_recur(body)
}

pub(super) fn fn_sig_contains_dynamic(sig: &CalcitFnTypeAnnotation, visited: &mut Vec<CalcitTypeAnnotation>) -> bool {
  sig
    .arg_types
    .iter()
    .any(|arg| type_contains_dynamic_resolving_aliases(arg, visited))
    || sig
      .rest_type
      .as_ref()
      .is_some_and(|rest| type_contains_dynamic_resolving_aliases(rest, visited))
    || type_contains_dynamic_resolving_aliases(&sig.return_type, visited)
}

pub(super) fn type_contains_dynamic_resolving_aliases(
  annotation: &Arc<CalcitTypeAnnotation>,
  visited: &mut Vec<CalcitTypeAnnotation>,
) -> bool {
  match annotation.as_ref() {
    CalcitTypeAnnotation::Dynamic => true,
    CalcitTypeAnnotation::List(inner)
    | CalcitTypeAnnotation::Set(inner)
    | CalcitTypeAnnotation::Ref(inner, _)
    | CalcitTypeAnnotation::Nullable(inner)
    | CalcitTypeAnnotation::JsPromise(inner)
    | CalcitTypeAnnotation::Variadic(inner) => type_contains_dynamic_resolving_aliases(inner, visited),
    CalcitTypeAnnotation::Map(key, value) => {
      type_contains_dynamic_resolving_aliases(key, visited) || type_contains_dynamic_resolving_aliases(value, visited)
    }
    CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::Tuple(args) => {
      args.iter().any(|arg| type_contains_dynamic_resolving_aliases(arg, visited))
    }
    CalcitTypeAnnotation::TypeRef(_, args) => {
      if args.iter().any(|arg| type_contains_dynamic_resolving_aliases(arg, visited)) {
        return true;
      }
      if visited.len() >= 64 || visited.contains(annotation.as_ref()) {
        return false;
      }
      let Some(expanded) = annotation.resolve_schema_alias() else {
        return false;
      };
      if matches!(
        expanded.as_ref(),
        CalcitTypeAnnotation::EnumDef(_)
          | CalcitTypeAnnotation::StructDef(_)
          | CalcitTypeAnnotation::TraitDef(_)
          | CalcitTypeAnnotation::ImplDef(_)
          | CalcitTypeAnnotation::OpenFamily(_)
      ) {
        return false;
      }
      visited.push(annotation.as_ref().clone());
      let result = type_contains_dynamic_resolving_aliases(&expanded, visited);
      visited.pop();
      result
    }
    CalcitTypeAnnotation::Fn(signature) => fn_sig_contains_dynamic(signature, visited),
    _ => false,
  }
}

pub(super) fn reject_wasm_boundary_dynamic(
  head: &CalcitSyntax,
  ns: &str,
  def_name: &str,
  def_schema: &Arc<CalcitTypeAnnotation>,
  body_fn_hint: Option<&Arc<CalcitFnTypeAnnotation>>,
  location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Result<(), CalcitErr> {
  let mut visited = Vec::new();
  let hint_has_dynamic = body_fn_hint.is_some_and(|sig| {
    let qualified = resolve_namespace_type_refs_for_body(Arc::new(CalcitTypeAnnotation::Fn(Arc::clone(sig))), ns);
    type_contains_dynamic_resolving_aliases(&qualified, &mut visited)
  });
  let schema_has_dynamic = !crate::snapshot::schema_annotation_is_missing(def_schema) && {
    let qualified = resolve_namespace_type_refs_for_body(def_schema.clone(), ns);
    type_contains_dynamic_resolving_aliases(&qualified, &mut visited)
  };
  let has_dynamic = hint_has_dynamic || schema_has_dynamic;
  if !has_dynamic {
    return Ok(());
  }
  let boundary = head.as_ref();
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "`{boundary}` boundary `{ns}/{def_name}` cannot contain `Dynamic` in parameter, rest, or return schema; declare concrete ABI-safe types on the WASM boundary"
    ),
    "E_WASM_TARGET",
    call_stack,
    find_preferred_macro_location(call_stack).or(location),
  ))
}

pub(super) fn reject_strict_whole_dynamic_public_schema(
  head: &CalcitSyntax,
  ns: &str,
  def_name: &str,
  schema: &Arc<CalcitTypeAnnotation>,
  has_embedded_fn_schema: bool,
  call_stack: &CallStackList,
  definition_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  let generated_by_macro = call_stack_contains_macro(call_stack) && !program::has_def_code(ns, def_name);
  if !strict_types_enabled()
    || !should_emit_project_source_lint(ns)
    || generated_by_macro
    || !matches!(schema.as_ref(), CalcitTypeAnnotation::Dynamic)
    || (has_embedded_fn_schema && !matches!(head, CalcitSyntax::Defmacro))
  {
    return Ok(());
  }

  let (contract_kind, canonical_schema) = if matches!(head, CalcitSyntax::Defmacro) {
    ("macro", "Macro")
  } else {
    ("function", "Fn")
  };
  let declaration = if crate::snapshot::schema_annotation_is_missing(schema) {
    format!("has no declared {contract_kind} schema")
  } else {
    format!("declares a whole-Dynamic {contract_kind} schema")
  };

  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "{ns}/{def_name} {declaration} at schema, so its contract cannot be checked; declare a structured `{canonical_schema}` schema and keep `Dynamic` only in individual argument, return, or `Expr<Dynamic>` positions for a reviewed open boundary"
    ),
    "E_BROAD_TYPE",
    call_stack,
    find_preferred_macro_location(call_stack).or(definition_location),
  ))
}

pub(super) fn reject_strict_unbound_type_slot_schema(
  ns: &str,
  def_name: &str,
  schema: &Arc<CalcitTypeAnnotation>,
  call_stack: &CallStackList,
  definition_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  if calcit::is_bundled_core_ns(ns) {
    return Ok(());
  }
  if strict_types_enabled()
    && should_emit_project_source_lint(ns)
    && let Some((path, slot)) = find_unbound_type_slot_schema(schema, "schema")
  {
    return Err(unbound_type_slot_error(ns, def_name, &path, &slot, call_stack, definition_location));
  }
  // Outside strict project source, and for slots bound to `Dynamic`, the slot
  // is a blocking error reported with the rest of the check (0.37.0; a
  // warning in 0.36.x), so dependency code that the entry leaves open fails too.
  for (path, slot, dynamic) in find_open_type_slots_in_schema(schema, "schema") {
    let message = if dynamic {
      format!(
        "{ns}/{def_name} uses type slot `*{slot}` at {path}, but the selected entry binds it to `Dynamic`, which does not count as bound"
      )
    } else {
      format!("{ns}/{def_name} uses type slot `*{slot}` at {path}, but the selected entry does not bind it")
    };
    let location = definition_location
      .clone()
      .unwrap_or_else(|| NodeLocation::new(Arc::from(ns), Arc::from(def_name), Arc::new(vec![])));
    push_advisory(LocatedWarning::new_with_detail(
      message,
      location,
      Some(crate::snapshot::UNBOUND_TYPE_SLOT_ERROR.to_owned()),
      Some(format!(
        "bind it to a named type with `calcit config set-type-slot :{slot} namespace/definition`"
      )),
    ));
  }
  Ok(())
}

/// Every distinct type slot in a schema that the selected entry leaves
/// unbound (`false`) or binds to `Dynamic` (`true`), with its first path.
pub(super) fn find_open_type_slots_in_schema(annotation: &Arc<CalcitTypeAnnotation>, path: &str) -> Vec<(String, Arc<str>, bool)> {
  let mut found: Vec<(String, Arc<str>, bool)> = vec![];
  find_schema_annotation(annotation, path, &mut |candidate, candidate_path| {
    if let CalcitTypeAnnotation::TypeSlot(name) = candidate.as_ref()
      && !found.iter().any(|(_, seen, _)| seen == name)
    {
      match calcit::resolve_type_slot(name) {
        None => found.push((candidate_path.to_owned(), name.clone(), false)),
        Some(resolved) if matches!(resolved.as_ref(), CalcitTypeAnnotation::Dynamic) => {
          found.push((candidate_path.to_owned(), name.clone(), true))
        }
        Some(_) => {}
      }
    }
    None::<()>
  });
  found
}

/// Render the same missing-entry-binding diagnostic for schema and use sites.
pub(super) fn unbound_type_slot_error(
  ns: &str,
  def_name: &str,
  path: &str,
  slot: &str,
  call_stack: &CallStackList,
  location: Option<NodeLocation>,
) -> CalcitErr {
  // Preserve caller-owned callback coordinates. Only source originating in a
  // different (macro) definition should move to the macro invocation.
  let location = location
    .map(|mut original| {
      // Nested core expansions can precede the owning macro. Follow only
      // frames that actually generated this source, from inner to outer.
      for frame in call_stack.as_list().iter() {
        if frame.kind == StackKind::Macro && frame.ns == original.ns && frame.def == original.def {
          let source = |location: &NodeLocation| location.def.as_ref() != GENERATED_DEF;
          if let Some(caller) = find_calcit_location_matching(&frame.code, source).or_else(|| {
            frame
              .args
              .iter()
              .find_map(|argument| find_calcit_location_matching(argument, source))
          }) {
            original = caller;
          }
        }
      }
      original
    })
    .or_else(|| find_preferred_macro_location(call_stack));
  CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "{ns}/{def_name} uses unbound type slot `*{slot}` at {path}; bind it for the selected entry to a named type with `calcit config set-type-slot :{slot} namespace/definition`; a `Dynamic` binding does not count as bound"
    ),
    "E_UNBOUND_TYPE_SLOT",
    call_stack,
    location,
  )
}

pub(super) fn reject_strict_bare_container_public_schema(
  ns: &str,
  def_name: &str,
  schema: &Arc<CalcitTypeAnnotation>,
  call_stack: &CallStackList,
  definition_location: Option<NodeLocation>,
) -> Result<(), CalcitErr> {
  if !strict_types_enabled() || !should_emit_project_source_lint(ns) {
    return Ok(());
  }
  let Some((path, container)) = find_bare_container_schema(schema, "schema") else {
    return Ok(());
  };
  Err(CalcitErr::use_msg_stack_location_with_code(
    CalcitErrKind::Type,
    format!(
      "{ns}/{def_name} exposes bare {container} at {path}, which implicitly inserts Dynamic type arguments; apply concrete type arguments, declare a shared :generics type variable, or write Dynamic explicitly for a reviewed open boundary"
    ),
    "E_SCHEMA_DEF_MISMATCH",
    call_stack,
    find_preferred_macro_location(call_stack).or(definition_location),
  ))
}

pub(super) fn validate_def_schema_during_preprocess(
  head: &CalcitSyntax,
  ns: &str,
  def_name: &str,
  args: &CalcitList,
  schema: &CalcitTypeAnnotation,
) -> Vec<String> {
  if !matches!(schema, CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::Macro(_)) {
    return vec![];
  }
  let code_kind = match head {
    CalcitSyntax::Defn => "defn",
    CalcitSyntax::DefWasmExport => "defwasm-export",
    CalcitSyntax::DefWasmImport => "defwasm-import",
    CalcitSyntax::Defmacro => "defmacro",
    _ => "non-macro definition",
  };
  if matches!(schema, CalcitTypeAnnotation::Fn(_)) && code_kind == "non-macro definition" {
    return vec![];
  }
  let code_shape = analyze_def_schema_param_shape(args);
  validate_definition_schema_shape(&format!("{ns}/{def_name}"), code_kind, &code_shape, schema)
}
