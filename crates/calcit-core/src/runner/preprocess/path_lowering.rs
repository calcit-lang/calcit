use super::*;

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

/// How a generated path traversal reports its outcome. Public `get-in`
/// returns `Result<T, PathError>`, while `update-in` hands its updater the
/// `Option` of the current leaf (retaining `Some nil` when an existing leaf
/// holds `nil`).
#[derive(Clone, Copy)]
pub(super) enum GeneratedPathOutcome {
  Option,
  UpdateOption,
  Result,
}

impl GeneratedPathOutcome {
  pub(super) fn found(self, value: Calcit, file_ns: &str) -> Calcit {
    match self {
      Self::Option | Self::UpdateOption => generated_core_call("Option", vec![Calcit::tag("some"), value], file_ns),
      Self::Result => generated_core_call("Result", vec![Calcit::tag("ok"), value], file_ns),
    }
  }

  pub(super) fn missing(self, file_ns: &str) -> Calcit {
    match self {
      Self::Option | Self::UpdateOption => generated_core_call("Option", vec![Calcit::tag("none")], file_ns),
      Self::Result => generated_core_call(
        "Result",
        vec![
          Calcit::tag("err"),
          generated_core_call("PathError", vec![Calcit::tag("missing")], file_ns),
        ],
        file_ns,
      ),
    }
  }
}

/// Expand one `get-in` traversal step. Every hop of a generated path is
/// statically proven, so only absence (never a shape failure) can occur.
pub(super) fn generated_get_in_step(
  current: Calcit,
  path: &[Calcit],
  outcome: GeneratedPathOutcome,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let none = outcome.missing(file_ns);
  let present = if let Some((key, rest)) = path.split_first() {
    let matched = if matches!(outcome, GeneratedPathOutcome::UpdateOption) && rest.is_empty() {
      // `update-in` forwards `get` directly on the final hop so an existing `nil`
      // leaf reaches the callback as `Some nil`, matching public `update-in`.
      generated_core_call("get", vec![current.to_owned(), key.to_owned()], file_ns)
    } else {
      let payload = generated_path_symbol("typed_path_value", file_ns, call_stack)?;
      let some_pattern = generated_call(vec![Calcit::tag("some"), payload.to_owned()]);
      let none_pattern = generated_call(vec![Calcit::tag("none")]);
      let some_branch = generated_call(vec![
        some_pattern,
        generated_get_in_step(payload, rest, outcome, file_ns, call_stack)?,
      ]);
      let none_branch = generated_call(vec![none_pattern, none.to_owned()]);
      generated_call(vec![
        Calcit::Syntax(CalcitSyntax::Match, Arc::from(file_ns)),
        generated_core_call("get", vec![current.to_owned(), key.to_owned()], file_ns),
        some_branch,
        none_branch,
      ])
    };
    let struct_message = if matches!(outcome, GeneratedPathOutcome::UpdateOption) {
      "update-in does not traverse Struct fields; use update with a direct field key"
    } else {
      "get-in does not traverse Struct fields; use (:field value) so the checker can enforce the declared type"
    };
    generated_if(
      generated_call(vec![Calcit::Proc(CalcitProc::StructQuestion), current.to_owned()]),
      generated_call(vec![Calcit::Proc(CalcitProc::Raise), Calcit::Str(Arc::from(struct_message))]),
      matched,
      file_ns,
    )
  } else {
    outcome.found(current.to_owned(), file_ns)
  };

  Ok(generated_if(
    generated_call(vec![Calcit::Proc(CalcitProc::NilQuestion), current]),
    none,
    present,
    file_ns,
  ))
}

/// Expand one Map-only `assoc-in` reconstruction step.
pub(super) fn generated_assoc_in_step(
  current: Calcit,
  value: &Calcit,
  path: &[Calcit],
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let Some((key, rest)) = path.split_first() else {
    return Ok(value.to_owned());
  };

  let data = generated_path_symbol("typed_path_data", file_ns, call_stack)?;
  let updated_child = if rest.is_empty() {
    value.to_owned()
  } else {
    let child = generated_path_symbol("typed_path_child", file_ns, call_stack)?;
    let empty_map = || generated_call(vec![Calcit::Proc(CalcitProc::NativeMap)]);
    let child_value = generated_if(
      generated_call(vec![Calcit::Proc(CalcitProc::NativeMapContains), data.to_owned(), key.to_owned()]),
      generated_core_call(
        "option:unwrap",
        vec![generated_call(vec![
          Calcit::Proc(CalcitProc::NativeMapGet),
          data.to_owned(),
          key.to_owned(),
        ])],
        file_ns,
      ),
      empty_map(),
      file_ns,
    );
    generated_let(
      child.to_owned(),
      child_value,
      generated_assoc_in_step(child, value, rest, file_ns, call_stack)?,
      file_ns,
    )
  };
  let assoc = generated_call(vec![
    Calcit::Proc(CalcitProc::NativeMapAssoc),
    data.to_owned(),
    key.to_owned(),
    updated_child,
  ]);
  let normalized = generated_let(data, current.to_owned(), assoc, file_ns);
  let non_nil = generated_if(
    generated_call(vec![Calcit::Proc(CalcitProc::NilQuestion), current.to_owned()]),
    generated_call(vec![
      Calcit::Proc(CalcitProc::Raise),
      Calcit::Str(Arc::from("assoc-in does not work on nil; pass {} as the root map")),
    ]),
    normalized,
    file_ns,
  );

  Ok(generated_if(
    generated_call(vec![Calcit::Proc(CalcitProc::StructQuestion), current]),
    generated_call(vec![
      Calcit::Proc(CalcitProc::Raise),
      Calcit::Str(Arc::from(
        "assoc-in does not traverse Struct fields; use assoc with a direct field key",
      )),
    ]),
    non_nil,
    file_ns,
  ))
}

#[derive(Clone, Copy)]
pub(super) enum TypedPathContainerKind {
  Map,
  List,
}

pub(super) fn typed_literal_update_path(
  base_type: &CalcitTypeAnnotation,
  path_arg: &Calcit,
  scope_types: &ScopeTypes,
  require_same_leaf_for: Option<&Calcit>,
  allow_list: bool,
) -> Option<Vec<(Calcit, TypedPathContainerKind)>> {
  let path_items = extract_literal_list_items(path_arg)?;
  if path_items.is_empty() {
    return None;
  }
  let mut current_type = CalcitTypeAnnotation::expand_schema_alias(&Arc::new(base_type.to_owned()));
  let mut hops = Vec::with_capacity(path_items.len());
  for (index, key) in path_items.iter().enumerate() {
    let is_last = index + 1 == path_items.len();
    match current_type.as_ref() {
      CalcitTypeAnnotation::Map(_, value_type) => {
        if !allow_list
          && matches!(value_type.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn)
          && require_same_leaf_for.is_some()
        {
          return None;
        }
        hops.push(((*key).to_owned(), TypedPathContainerKind::Map));
        current_type = CalcitTypeAnnotation::expand_schema_alias(value_type);
      }
      CalcitTypeAnnotation::List(elem_type) if allow_list => {
        let key_ty = resolve_type_value(key, scope_types)?;
        if !key_ty.is_proven_for(&CalcitTypeAnnotation::Number) {
          return None;
        }
        hops.push(((*key).to_owned(), TypedPathContainerKind::List));
        current_type = CalcitTypeAnnotation::expand_schema_alias(elem_type);
      }
      _ => return None,
    }
    if is_last
      && let Some(replacement) = require_same_leaf_for
      && (matches!(current_type.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn)
        || !resolve_type_value(replacement, scope_types).is_some_and(|actual| actual.is_proven_for(&current_type)))
    {
      return None;
    }
  }
  if require_same_leaf_for.is_none() && matches!(current_type.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::DynFn) {
    return None;
  }
  Some(hops)
}

pub(super) fn generated_nested_map_chain(path: &[Calcit], value: Calcit) -> Calcit {
  let Some((key, rest)) = path.split_first() else {
    return value;
  };
  let empty_map = generated_call(vec![Calcit::Proc(CalcitProc::NativeMap)]);
  let child = generated_nested_map_chain(rest, value);
  generated_call(vec![Calcit::Proc(CalcitProc::NativeMapAssoc), empty_map, key.to_owned(), child])
}

pub(super) fn generated_mixed_assoc_in_step(
  current: Calcit,
  value: &Calcit,
  path: &[(Calcit, TypedPathContainerKind)],
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let remaining_list_hops = path.iter().filter(|(_, kind)| matches!(kind, TypedPathContainerKind::List)).count();
  generated_mixed_assoc_in_step_inner(current, value, path, remaining_list_hops, file_ns, call_stack)
}

pub(super) fn generated_mixed_assoc_in_step_inner(
  current: Calcit,
  value: &Calcit,
  path: &[(Calcit, TypedPathContainerKind)],
  remaining_list_hops: usize,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let Some(((key, kind), rest)) = path.split_first() else {
    return Ok(value.to_owned());
  };
  match kind {
    TypedPathContainerKind::Map => {
      if remaining_list_hops == 0 {
        let map_keys = path.iter().map(|(k, _)| k.to_owned()).collect::<Vec<_>>();
        return generated_assoc_in_step(current, value, &map_keys, file_ns, call_stack);
      }
      let data = generated_path_symbol("typed_path_data", file_ns, call_stack)?;
      let child = generated_path_symbol("typed_path_child", file_ns, call_stack)?;
      let present_child = generated_let(
        child.to_owned(),
        generated_core_call(
          "option:unwrap",
          vec![generated_call(vec![
            Calcit::Proc(CalcitProc::NativeMapGet),
            data.to_owned(),
            key.to_owned(),
          ])],
          file_ns,
        ),
        generated_mixed_assoc_in_step_inner(child, value, rest, remaining_list_hops, file_ns, call_stack)?,
        file_ns,
      );
      // When a Map key is absent ahead of an expected List hop, public
      // `assoc-in` / `update-in` materializes the remaining path as nested Maps
      // rather than indexing into an empty Map with NativeListAssoc.
      let rest_keys = rest.iter().map(|(k, _)| k.to_owned()).collect::<Vec<_>>();
      let missing_child = generated_nested_map_chain(&rest_keys, value.to_owned());
      let updated_child = generated_if(
        generated_call(vec![Calcit::Proc(CalcitProc::NativeMapContains), data.to_owned(), key.to_owned()]),
        present_child,
        missing_child,
        file_ns,
      );
      let assoc = generated_call(vec![
        Calcit::Proc(CalcitProc::NativeMapAssoc),
        data.to_owned(),
        key.to_owned(),
        updated_child,
      ]);
      Ok(generated_let(data, current, assoc, file_ns))
    }
    TypedPathContainerKind::List => {
      let data = generated_path_symbol("typed_path_data", file_ns, call_stack)?;
      let updated_child = if rest.is_empty() {
        value.to_owned()
      } else {
        let child = generated_path_symbol("typed_path_child", file_ns, call_stack)?;
        let elem = generated_call(vec![Calcit::Proc(CalcitProc::NativeListNth), data.to_owned(), key.to_owned()]);
        generated_let(
          child.to_owned(),
          elem,
          generated_mixed_assoc_in_step_inner(child, value, rest, remaining_list_hops - 1, file_ns, call_stack)?,
          file_ns,
        )
      };
      let assoc = generated_call(vec![
        Calcit::Proc(CalcitProc::NativeListAssoc),
        data.to_owned(),
        key.to_owned(),
        updated_child,
      ]);
      Ok(generated_let(data, current, assoc, file_ns))
    }
  }
}

pub(super) fn generated_typed_dissoc_in_step(
  current: Calcit,
  path: &[(Calcit, TypedPathContainerKind)],
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Calcit, CalcitErr> {
  let Some(((key, kind), rest)) = path.split_first() else {
    return Ok(current);
  };
  match kind {
    TypedPathContainerKind::Map => {
      if rest.is_empty() {
        return Ok(generated_call(vec![
          Calcit::Proc(CalcitProc::NativeMapDissoc),
          current,
          key.to_owned(),
        ]));
      }
      let data = generated_path_symbol("typed_path_data", file_ns, call_stack)?;
      let child = generated_path_symbol("typed_path_child", file_ns, call_stack)?;
      let next_child = generated_if(
        generated_call(vec![Calcit::Proc(CalcitProc::NativeMapContains), data.to_owned(), key.to_owned()]),
        generated_core_call(
          "option:unwrap",
          vec![generated_call(vec![
            Calcit::Proc(CalcitProc::NativeMapGet),
            data.to_owned(),
            key.to_owned(),
          ])],
          file_ns,
        ),
        generated_call(vec![
          Calcit::Proc(CalcitProc::Raise),
          Calcit::Str(Arc::from("dissoc-in missing intermediate key")),
        ]),
        file_ns,
      );
      let updated_child = generated_let(
        child.to_owned(),
        next_child,
        generated_typed_dissoc_in_step(child, rest, file_ns, call_stack)?,
        file_ns,
      );
      let assoc = generated_call(vec![
        Calcit::Proc(CalcitProc::NativeMapAssoc),
        data.to_owned(),
        key.to_owned(),
        updated_child,
      ]);
      Ok(generated_let(data, current, assoc, file_ns))
    }
    TypedPathContainerKind::List => {
      if rest.is_empty() {
        return Ok(generated_call(vec![
          Calcit::Proc(CalcitProc::NativeListDissoc),
          current,
          key.to_owned(),
        ]));
      }
      let data = generated_path_symbol("typed_path_data", file_ns, call_stack)?;
      let child = generated_path_symbol("typed_path_child", file_ns, call_stack)?;
      let next_child = generated_call(vec![Calcit::Proc(CalcitProc::NativeListNth), data.to_owned(), key.to_owned()]);
      let updated_child = generated_let(
        child.to_owned(),
        next_child,
        generated_typed_dissoc_in_step(child, rest, file_ns, call_stack)?,
        file_ns,
      );
      let assoc = generated_call(vec![
        Calcit::Proc(CalcitProc::NativeListAssoc),
        data.to_owned(),
        key.to_owned(),
        updated_child,
      ]);
      Ok(generated_let(data, current, assoc, file_ns))
    }
  }
}

pub(super) fn expand_typed_lookup_path_call(
  base: &Calcit,
  base_type: &CalcitTypeAnnotation,
  path_arg: &Calcit,
  outcome: GeneratedPathOutcome,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  let expanded_base = CalcitTypeAnnotation::expand_schema_alias(&Arc::new(base_type.to_owned()));
  if let Some(path_items) = extract_literal_list_items(path_arg) {
    if matches!(expanded_base.as_ref(), CalcitTypeAnnotation::Nil) {
      let base_binding = generated_path_symbol("typed_path_base", file_ns, call_stack)?;
      let mut path_bindings = Vec::with_capacity(path_items.len());
      for key in path_items {
        let binding = generated_path_symbol("typed_path_key", file_ns, call_stack)?;
        path_bindings.push((binding, key.to_owned()));
      }
      let body = generated_lets(path_bindings, outcome.missing(file_ns), file_ns);
      return Ok(Some(generated_let(base_binding, base.to_owned(), body, file_ns)));
    }
    if path_items.is_empty()
      && !matches!(
        expanded_base.as_ref(),
        CalcitTypeAnnotation::Nullable(..)
          | CalcitTypeAnnotation::Dynamic
          | CalcitTypeAnnotation::DynFn
          | CalcitTypeAnnotation::TypeVar(_)
      )
    {
      let base_binding = generated_path_symbol("typed_path_base", file_ns, call_stack)?;
      let body = outcome.found(base_binding.to_owned(), file_ns);
      return Ok(Some(generated_let(base_binding, base.to_owned(), body, file_ns)));
    }
  }
  let Some(path) = fully_typed_literal_lookup_path(expanded_base.as_ref(), path_arg, scope_types) else {
    return Ok(None);
  };
  let base_binding = generated_path_symbol("typed_path_base", file_ns, call_stack)?;
  let mut path_bindings = Vec::with_capacity(path.len());
  let mut path_locals = Vec::with_capacity(path.len());
  for key in path {
    let binding = generated_path_symbol("typed_path_key", file_ns, call_stack)?;
    path_locals.push(binding.to_owned());
    path_bindings.push((binding, key));
  }
  let body = generated_get_in_step(base_binding.to_owned(), &path_locals, outcome, file_ns, call_stack)?;
  let body = generated_lets(path_bindings, body, file_ns);
  Ok(Some(generated_let(base_binding, base.to_owned(), body, file_ns)))
}

/// Expand eligible core path calls and leave every uncertain case untouched.
pub(super) fn try_expand_typed_literal_path_call(
  head: &Calcit,
  args: &CalcitList,
  scope_types: &ScopeTypes,
  file_ns: &str,
  call_stack: &CallStackList,
) -> Result<Option<Calcit>, CalcitErr> {
  let Calcit::Import(CalcitImport { ns, def, .. }) = head else {
    return Ok(None);
  };
  if ns.as_ref() != calcit::CORE_NS {
    return Ok(None);
  }

  let Some(base) = args.first() else { return Ok(None) };
  let Some(path_arg) = args.get(1) else { return Ok(None) };
  let Some(base_type) = resolve_type_value(base, scope_types) else {
    return Ok(None);
  };

  match def.as_ref() {
    "get-in" if args.len() == 2 => expand_typed_lookup_path_call(
      base,
      base_type.as_ref(),
      path_arg,
      GeneratedPathOutcome::Result,
      scope_types,
      file_ns,
      call_stack,
    ),
    "&get-in" if args.len() == 2 => expand_typed_lookup_path_call(
      base,
      base_type.as_ref(),
      path_arg,
      GeneratedPathOutcome::Option,
      scope_types,
      file_ns,
      call_stack,
    ),
    "assoc-in" if args.len() == 3 => {
      if let Some(path_items) = extract_literal_list_items(path_arg)
        && path_items.is_empty()
      {
        let base_binding = generated_path_symbol("typed_path_base", file_ns, call_stack)?;
        let value_binding = generated_path_symbol("typed_path_replacement", file_ns, call_stack)?;
        let body = generated_let(value_binding.to_owned(), args[2].to_owned(), value_binding, file_ns);
        return Ok(Some(generated_let(base_binding, base.to_owned(), body, file_ns)));
      }
      if let Some(hops) = typed_literal_update_path(base_type.as_ref(), path_arg, scope_types, Some(&args[2]), true) {
        let base_binding = generated_path_symbol("typed_path_base", file_ns, call_stack)?;
        let value_binding = generated_path_symbol("typed_path_replacement", file_ns, call_stack)?;
        let mut path_bindings = Vec::with_capacity(hops.len());
        let mut path_hops = Vec::with_capacity(hops.len());
        for (key, kind) in hops {
          let binding = generated_path_symbol("typed_path_key", file_ns, call_stack)?;
          path_hops.push((binding.to_owned(), kind));
          path_bindings.push((binding, key));
        }
        let body = generated_mixed_assoc_in_step(base_binding.to_owned(), &value_binding, &path_hops, file_ns, call_stack)?;
        let body = generated_let(value_binding, args[2].to_owned(), body, file_ns);
        let body = generated_lets(path_bindings, body, file_ns);
        return Ok(Some(generated_let(base_binding, base.to_owned(), body, file_ns)));
      }
      let Some(path) = fully_typed_literal_assoc_path(base_type.as_ref(), path_arg) else {
        return Ok(None);
      };
      let mut leaf_type = base_type;
      for _ in &path {
        let CalcitTypeAnnotation::Map(_, member) = leaf_type.as_ref() else {
          return Ok(None);
        };
        leaf_type = member.clone();
      }
      // Map-only expansion uses homogeneous assoc primitives. A replacement
      // that changes the leaf family must retain the public path operation,
      // rather than generating an unchecked call with a different contract.
      if !resolve_type_value(&args[2], scope_types).is_some_and(|actual| actual.is_proven_for(&leaf_type)) {
        return Ok(None);
      }
      let base_binding = generated_path_symbol("typed_path_base", file_ns, call_stack)?;
      let value_binding = generated_path_symbol("typed_path_replacement", file_ns, call_stack)?;
      let mut path_bindings = Vec::with_capacity(path.len());
      let mut path_locals = Vec::with_capacity(path.len());
      for key in path {
        let binding = generated_path_symbol("typed_path_key", file_ns, call_stack)?;
        path_locals.push(binding.to_owned());
        path_bindings.push((binding, key));
      }
      let body = generated_assoc_in_step(base_binding.to_owned(), &value_binding, &path_locals, file_ns, call_stack)?;
      let body = generated_let(value_binding, args[2].to_owned(), body, file_ns);
      let body = generated_lets(path_bindings, body, file_ns);
      Ok(Some(generated_let(base_binding, base.to_owned(), body, file_ns)))
    }
    "dissoc-in" if args.len() == 2 => {
      if extract_literal_list_items(path_arg).is_some_and(|path| path.is_empty()) {
        return Ok(Some(base.to_owned()));
      }
      let Some(hops) = typed_literal_update_path(base_type.as_ref(), path_arg, scope_types, None, true) else {
        return Ok(None);
      };
      let base_binding = generated_path_symbol("typed_path_base", file_ns, call_stack)?;
      let mut path_bindings = Vec::with_capacity(hops.len());
      let mut path_hops = Vec::with_capacity(hops.len());
      for (key, kind) in hops {
        let binding = generated_path_symbol("typed_path_key", file_ns, call_stack)?;
        path_hops.push((binding.to_owned(), kind));
        path_bindings.push((binding, key));
      }
      let body = generated_typed_dissoc_in_step(base_binding.to_owned(), &path_hops, file_ns, call_stack)?;
      let body = generated_lets(path_bindings, body, file_ns);
      Ok(Some(generated_let(base_binding, base.to_owned(), body, file_ns)))
    }
    "update-in" if args.len() == 3 => {
      if extract_literal_list_items(path_arg).is_some_and(|path| path.is_empty()) {
        // The literal empty list has no effects. Bind the receiver and
        // updater in source order instead of entering a dynamic walker.
        let base_binding = generated_path_symbol("typed_path_base", file_ns, call_stack)?;
        let updater_binding = generated_path_symbol("typed_path_updater", file_ns, call_stack)?;
        let current = generated_optional_value(base_binding.to_owned(), file_ns);
        let body = generated_call(vec![updater_binding.to_owned(), current]);
        let body = generated_let(updater_binding, args[2].to_owned(), body, file_ns);
        return Ok(Some(generated_let(base_binding, base.to_owned(), body, file_ns)));
      }
      if let Some(hops) = typed_literal_update_path(base_type.as_ref(), path_arg, scope_types, None, true)
        && hops.iter().any(|(_, kind)| matches!(kind, TypedPathContainerKind::List))
      {
        let base_binding = generated_path_symbol("typed_path_base", file_ns, call_stack)?;
        let updater_binding = generated_path_symbol("typed_path_updater", file_ns, call_stack)?;
        let replacement_binding = generated_path_symbol("typed_path_replacement", file_ns, call_stack)?;
        let mut path_bindings = Vec::with_capacity(hops.len());
        let mut path_hops = Vec::with_capacity(hops.len());
        let mut path_locals = Vec::with_capacity(hops.len());
        for (key, kind) in hops {
          let binding = generated_path_symbol("typed_path_key", file_ns, call_stack)?;
          path_hops.push((binding.to_owned(), kind));
          path_locals.push(binding.to_owned());
          path_bindings.push((binding, key));
        }
        let current = generated_get_in_step(
          base_binding.to_owned(),
          &path_locals,
          GeneratedPathOutcome::UpdateOption,
          file_ns,
          call_stack,
        )?;
        let replacement = generated_call(vec![updater_binding.to_owned(), current]);
        let body = generated_mixed_assoc_in_step(base_binding.to_owned(), &replacement_binding, &path_hops, file_ns, call_stack)?;
        let body = generated_let(replacement_binding, replacement, body, file_ns);
        let body = generated_let(updater_binding, args[2].to_owned(), body, file_ns);
        let body = generated_lets(path_bindings, body, file_ns);
        return Ok(Some(generated_let(base_binding, base.to_owned(), body, file_ns)));
      }
      let Some(path) = fully_typed_literal_assoc_path(base_type.as_ref(), path_arg) else {
        return Ok(None);
      };
      let base_binding = generated_path_symbol("typed_path_base", file_ns, call_stack)?;
      let updater_binding = generated_path_symbol("typed_path_updater", file_ns, call_stack)?;
      let replacement_binding = generated_path_symbol("typed_path_replacement", file_ns, call_stack)?;
      let mut path_bindings = Vec::with_capacity(path.len());
      let mut path_locals = Vec::with_capacity(path.len());
      for key in path {
        let binding = generated_path_symbol("typed_path_key", file_ns, call_stack)?;
        path_locals.push(binding.to_owned());
        path_bindings.push((binding, key));
      }
      let current = generated_get_in_step(
        base_binding.to_owned(),
        &path_locals,
        GeneratedPathOutcome::UpdateOption,
        file_ns,
        call_stack,
      )?;
      let replacement = generated_call(vec![updater_binding.to_owned(), current]);
      let body = generated_assoc_in_step(base_binding.to_owned(), &replacement_binding, &path_locals, file_ns, call_stack)?;
      let body = generated_let(replacement_binding, replacement, body, file_ns);
      let body = generated_let(updater_binding, args[2].to_owned(), body, file_ns);
      let body = generated_lets(path_bindings, body, file_ns);
      Ok(Some(generated_let(base_binding, base.to_owned(), body, file_ns)))
    }
    _ => Ok(None),
  }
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
    value if matches!(value, CalcitTypeAnnotation::EnumValue(_)) || value.resolve_to_enum().is_some() => Some(generated_if(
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
    value if matches!(value, CalcitTypeAnnotation::EnumValue(_)) || value.resolve_to_enum().is_some() => {
      (CalcitProc::NativeEnumCount, CalcitProc::NativeEnumNth)
    }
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
  let checked_lowering = resolve_checked_call_contract(fn_ns, fn_def, args, scope_types).and_then(|contract| contract.lowering);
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
    T::EnumValue(_) if !enum_overrides_trait => Some((CalcitProc::NativeEnumCount, CalcitProc::NativeEnumNth)),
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
    ("get", 2, T::Map(_, _)) if matches!(checked_lowering, Some(CheckedCallLowering::TypedOptionalAccess)) => {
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
    ("get", 2, _) if indexed_procs.is_some() && matches!(checked_lowering, Some(CheckedCallLowering::TypedOptionalAccess)) => {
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
