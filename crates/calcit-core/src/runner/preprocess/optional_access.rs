use super::*;

/// Build a location-free import for a compiler-generated core call.
pub(super) fn core_import(def: &str, file_ns: &str) -> Calcit {
  Calcit::Import(CalcitImport {
    ns: calcit::CORE_NS.into(),
    def: Arc::from(def),
    info: Arc::new(ImportInfo::Core { at_ns: Arc::from(file_ns) }),
    def_id: Some(program::ensure_def_id(calcit::CORE_NS, def).0),
  })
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
  generated_if(
    generated_call(vec![Calcit::Proc(CalcitProc::NumberQuestion), index]),
    in_bounds,
    none,
    file_ns,
  )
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
    T::Dynamic | T::Union(_) | T::TraitDef(_) | T::ImplDef(_) | T::OpenFamily(_) | T::TypeVar(_) | T::TraitSet(_) | T::TypeSlot(_) => {
      true
    }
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
    ("get" | "nth", 2, _) if indexed_procs.is_some() => {
      let (count_proc, nth_proc) = indexed_procs.expect("guarded indexed procs");
      let receiver = generated_path_symbol(&format!("typed_{fn_def}_receiver"), file_ns, call_stack)?;
      let index = generated_path_symbol(&format!("typed_{fn_def}_index"), file_ns, call_stack)?;
      let body = generated_optional_index_access(receiver.to_owned(), index.to_owned(), count_proc, nth_proc, file_ns);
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
        || (matches!(receiver_type.as_ref(), T::TypeVar(_) | T::TraitSet(_) | T::DynTrait(_))
          && receiver_type.satisfies_trait_bound(&lookup_trait)) =>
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
      let migration = if matches!(receiver_type.as_ref(), T::Nullable(_)) || receiver_type.is_option_type() {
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

#[allow(clippy::too_many_arguments)]
pub(super) fn try_inline_and_lower_method_call(
  method_head: &Calcit,
  processed_args: &CalcitList,
  scope_defs: &HashSet<Arc<str>>,
  scope_types: &mut ScopeTypes,
  file_ns: &str,
  call_info: &CallTypeCheckInfo,
  call_location: Option<NodeLocation>,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  let Some(optimized_call) = try_inline_method_call(method_head, processed_args, scope_types, call_info, call_stack)? else {
    return Ok(None);
  };
  if let Some(expanded) = try_expand_inlined_typed_optional_access(&optimized_call, scope_types, file_ns, call_stack, call_location)? {
    return preprocess_recorded_lowering(
      post_lowering::RewriteOrigin::TypedAccess,
      || optimized_call.clone(),
      &expanded,
      scope_defs,
      scope_types,
      file_ns,
      call_stack,
    )
    .map(Some);
  }
  Ok(Some(optimized_call))
}
