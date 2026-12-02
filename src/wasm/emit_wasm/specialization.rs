use super::*;

pub(super) fn inline_option_types(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  params: usize,
  shape: (usize, bool),
) -> Vec<Arc<CalcitTypeAnnotation>> {
  if shape == (params, false) {
    infer_wasm_static_type(ctx, expr)
      .and_then(|annotation| annotation.resolve_to_fn())
      .map(|signature| {
        let count = crate::wasm::host::calcit::trailing_option_arg_count(&signature.arg_types, params);
        signature.arg_types.iter().skip(params - count).cloned().collect::<Vec<_>>()
      })
      .unwrap_or_default()
  } else {
    vec![]
  }
}

pub(super) fn capture_inline_closure(ctx: &WasmGenCtx, expr: &Calcit) -> Option<Arc<InlineClosure>> {
  capture_inline_closure_in_scope(ctx, expr, &ctx.local_types, &ctx.lambda_locals)
}

pub(super) fn capture_inline_closure_in_scope(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
) -> Option<Arc<InlineClosure>> {
  let (params, body) = try_extract_inline_lambda(expr)?;
  let (required, rest) = inline_lambda_shape(expr)?;
  let option_types = inline_option_types(ctx, expr, params.len(), (required, rest));
  let self_name = match expr {
    Calcit::Fn { info, .. } => {
      let n = info.name.as_ref();
      if n.is_empty() || n.starts_with("fn%") {
        None
      } else {
        Some(n.to_owned())
      }
    }
    Calcit::List(items) if matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::Defn, _))) => match items.get(1) {
      Some(Calcit::Symbol { sym, .. } | Calcit::Local(CalcitLocal { sym, .. })) => {
        let n = sym.as_ref();
        if n.is_empty() || n.starts_with("fn%") {
          None
        } else {
          Some(n.to_owned())
        }
      }
      _ => None,
    },
    _ => None,
  };
  Some(Arc::new(InlineClosure {
    required: required - option_types.len(),
    params,
    rest,
    option_types,
    body,
    captured_locals: ctx.locals.clone(),
    captured_local_types: local_types.clone(),
    captured_closures: closures.clone(),
    self_name,
    materialized_local: None,
    captured_self_closure: ctx.self_closure.as_ref().map(|s| Arc::new(s.clone())),
  }))
}

/// The `(required, rest)` parameter shape of a lambda accepted by
/// `try_extract_inline_lambda`, which drops the `?` / `&` markers from its
/// parameter names. Native binding makes every parameter after `?` optional
/// and binds the single parameter after `&` to the remaining arguments.
/// Returns `None` for a marker layout native binding rejects.
pub(super) fn inline_lambda_shape(expr: &Calcit) -> Option<(usize, bool)> {
  let labels: Vec<CalcitArgLabel> = match expr {
    Calcit::Fn { info, .. } => match info.args.as_ref() {
      CalcitFnArgs::Args(idxs) => return Some((idxs.len(), false)),
      CalcitFnArgs::MarkedArgs(labels) => labels.clone(),
    },
    Calcit::List(items) => match items.get(2) {
      Some(Calcit::List(args)) => args
        .iter()
        .map(|arg| match arg {
          Calcit::Local(CalcitLocal { sym, .. }) | Calcit::Symbol { sym, .. } => match sym.as_ref() {
            "&" => Some(CalcitArgLabel::RestMark),
            "?" => None,
            _ => Some(CalcitArgLabel::Idx(0)),
          },
          Calcit::Syntax(CalcitSyntax::ArgSpread, _) => Some(CalcitArgLabel::RestMark),
          _ => None,
        })
        .collect::<Option<Vec<_>>>()?,
      _ => return None,
    },
    _ => return None,
  };
  arg_labels_shape(&labels)
}

/// The `(required, rest)` shape of a marked parameter list; see
/// `inline_lambda_shape`.
pub(super) fn arg_labels_shape(labels: &[CalcitArgLabel]) -> Option<(usize, bool)> {
  let (mut required, mut rest, mut rest_params) = (0, false, 0);
  for label in labels {
    match label {
      CalcitArgLabel::Idx(_) if rest => rest_params += 1,
      CalcitArgLabel::Idx(_) => required += 1,
      CalcitArgLabel::RestMark if !rest => rest = true,
      _ => return None,
    }
  }
  (!rest || rest_params == 1).then_some((required, rest))
}

pub(super) type InlineBinding = (InlineArgument, Option<WasmTypeEvidence>);

/// Binds call arguments to an inline closure's parameters like native binding:
/// a missing `?` parameter is nil and a `&` parameter receives the trailing
/// arguments as a list. Returns one binding per parameter.
pub(super) fn bind_inline_closure_args(
  ctx: &mut WasmGenCtx,
  closure: &InlineClosure,
  mut args: Vec<InlineBinding>,
) -> Result<Vec<InlineBinding>, String> {
  if !closure.accepts(args.len()) {
    return Err(format!(
      "inline closure expects {} argument(s), got {}",
      closure.describe_arity(),
      args.len()
    ));
  }
  let positional = closure.positional();
  let trailing = if args.len() > positional {
    args.split_off(positional)
  } else {
    vec![]
  };
  while args.len() < positional {
    let evidence = if args.len() >= positional - closure.option_types.len() {
      let none = nominal_option_none_expression()?;
      let evidence = infer_wasm_value_evidence(ctx, &none).ok_or("nominal None has no static type evidence")?;
      emit_expr(ctx, &none)?;
      evidence
    } else {
      ctx.emit(f64_const(0.0));
      WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Nil))
    };
    let local = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(local));
    args.push((InlineArgument::Value(local), Some(evidence)));
  }
  if closure.rest {
    let items = trailing
      .into_iter()
      .map(|(arg, _)| match arg {
        InlineArgument::Value(local) => Ok(local),
        InlineArgument::Closure(c, materialized) => match materialized {
          Some(local) => Ok(local),
          None => closure::emit_materialize_inline_closure(ctx, &c, None),
        },
      })
      .collect::<Result<Vec<_>, String>>()?;
    let list = emit_list_from_locals(ctx, &items);
    args.push((
      InlineArgument::Value(list),
      Some(WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::List(
        DYNAMIC_TYPE.clone(),
      )))),
    ));
  }
  Ok(args)
}

/// Installs bound arguments as the closure's parameters in the current scope.
pub(super) fn install_inline_closure_bindings(ctx: &mut WasmGenCtx, closure: &InlineClosure, bindings: Vec<InlineBinding>) {
  for (param, (binding, annotation)) in closure.params.iter().zip(bindings) {
    match binding {
      InlineArgument::Value(local) => {
        ctx.lambda_locals.remove(param);
        ctx.locals.insert(param.clone(), local);
        if let Some(annotation) = annotation {
          ctx.local_types.insert(param.clone(), annotation);
        } else {
          ctx.local_types.remove(param);
        }
      }
      InlineArgument::Closure(value, materialized) => {
        if let Some(local) = materialized {
          ctx.locals.insert(param.clone(), local);
        } else {
          ctx.locals.remove(param);
        }
        ctx.local_types.remove(param);
        if closure::inline_closure_requires_materialization(&value) {
          ctx.lambda_locals.remove(param);
        } else {
          ctx.lambda_locals.insert(param.clone(), value);
        }
      }
    }
  }
}

pub(super) fn resolve_inline_closure(ctx: &WasmGenCtx, expr: &Calcit) -> Option<Arc<InlineClosure>> {
  resolve_inline_closure_in_scope(ctx, expr, &ctx.local_types, &ctx.lambda_locals)
}

pub(super) fn body_references_definition(exprs: &[Calcit], qualified: &str) -> bool {
  fn visit(expr: &Calcit, qualified: &str) -> bool {
    if direct_definition_reference(expr).as_deref() == Some(qualified) {
      return true;
    }
    match expr {
      Calcit::List(xs) => xs.iter().any(|x| visit(x, qualified)),
      _ => false,
    }
  }
  exprs.iter().any(|e| visit(e, qualified))
}

pub(super) fn resolve_inline_closure_in_scope(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
) -> Option<Arc<InlineClosure>> {
  match expr {
    Calcit::Local(local) => closures.get(local.sym.as_ref()).cloned(),
    Calcit::Symbol { sym, .. } if closures.contains_key(sym.as_ref()) => closures.get(sym.as_ref()).cloned(),
    Calcit::Symbol { sym, .. } if local_types.contains_key(sym.as_ref()) || ctx.locals.contains_key(sym.as_ref()) => None,
    Calcit::Import(_) | Calcit::Symbol { .. } => {
      let qualified = direct_definition_reference(expr)?;
      if ctx.specialization_stack.iter().any(|active| active == &qualified)
        || (ctx.source_fn_index.is_some() && ctx.source_fn_index == ctx.fn_index.get(&qualified).copied())
      {
        return None;
      }
      let definition = ctx.static_fn_defs.get(&qualified)?;
      if !definition.fixed_arity
        || !(definition_requires_nil_specialization(definition)
          || definition_requires_trait_specialization(definition)
          || enum_shape_parameters(definition).next().is_some())
        || body_references_definition(&definition.body, &qualified)
      {
        return None;
      }
      // A known immutable definition alias can stay compiler-side until its
      // call supplies concrete parameter evidence, instead of materializing an
      // unspecialized function-table entry. It captures no caller bindings.
      let optional = crate::wasm::host::calcit::trailing_option_arg_count(&definition.arg_types, definition.params.len());
      Some(Arc::new(InlineClosure {
        params: definition.params.clone(),
        required: definition.params.len() - optional,
        rest: false,
        option_types: definition
          .arg_types
          .iter()
          .skip(definition.params.len() - optional)
          .cloned()
          .collect(),
        body: definition.body.clone(),
        captured_locals: HashMap::new(),
        captured_local_types: HashMap::new(),
        captured_closures: HashMap::new(),
        ..InlineClosure::default()
      }))
    }
    _ => capture_inline_closure_in_scope(ctx, expr, local_types, closures)
      .or_else(|| resolve_composed_inline_closure_in_scope(ctx, expr, local_types, closures)),
  }
}

pub(super) fn coerce_to_inline_closure_in_scope(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  arity: usize,
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
) -> Option<Arc<InlineClosure>> {
  let (effects, tail) = inline_closure_tail(expr);
  if !effects.is_empty() {
    return None;
  }
  if let Some(closure) = resolve_inline_closure_in_scope(ctx, tail, local_types, closures) {
    return closure.accepts(arity).then_some(closure);
  }
  if let Calcit::Proc(proc) = tail {
    let params = (0..arity).map(|i| format!("__fn_comp_arg_{i}__")).collect::<Vec<_>>();
    let mut call = Vec::with_capacity(arity + 1);
    call.push(Calcit::Proc(*proc));
    for param in &params {
      call.push(Calcit::Local(CalcitLocal {
        idx: 0,
        sym: Arc::from(param.as_str()),
        info: Arc::new(crate::wasm::host::calcit::CalcitSymbolInfo {
          at_ns: Arc::from(crate::wasm::host::calcit::CORE_NS),
          at_def: Arc::from(""),
        }),
        location: None,
        type_info: DYNAMIC_TYPE.clone(),
      }));
    }
    return Some(Arc::new(InlineClosure {
      params,
      required: arity,
      rest: false,
      option_types: vec![],
      body: vec![Calcit::from(call)],
      captured_locals: HashMap::new(),
      captured_local_types: HashMap::new(),
      captured_closures: HashMap::new(),
      ..InlineClosure::default()
    }));
  }
  if let Some(import) = resolve_known_function_value(ctx, tail) {
    let qualified = format!("{}/{}", import.ns, import.def);
    let accepts_arity = match (ctx.fn_arity.get(&qualified), ctx.fn_has_rest.get(&qualified)) {
      (Some(&n), None) => n as usize == arity,
      (_, Some(&fixed)) => (fixed as usize) <= arity,
      _ => false,
    };
    if !accepts_arity {
      return None;
    }
    let params = (0..arity).map(|i| format!("__fn_comp_arg_{i}__")).collect::<Vec<_>>();
    let mut call = Vec::with_capacity(arity + 1);
    call.push(Calcit::Import(import.clone()));
    for param in &params {
      call.push(Calcit::Local(CalcitLocal {
        idx: 0,
        sym: Arc::from(param.as_str()),
        info: Arc::new(crate::wasm::host::calcit::CalcitSymbolInfo {
          at_ns: import.ns.clone(),
          at_def: import.def.clone(),
        }),
        location: None,
        type_info: DYNAMIC_TYPE.clone(),
      }));
    }
    return Some(Arc::new(InlineClosure {
      params,
      required: arity,
      rest: false,
      option_types: vec![],
      body: vec![Calcit::from(call)],
      captured_locals: HashMap::new(),
      captured_local_types: HashMap::new(),
      captured_closures: HashMap::new(),
      ..InlineClosure::default()
    }));
  }
  None
}

pub(super) fn resolve_composed_inline_closure_in_scope(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
) -> Option<Arc<InlineClosure>> {
  let Calcit::List(items) = expr else {
    return None;
  };
  if items.len() != 3 {
    return None;
  }
  let (target_def, first_arity, second_arity) = match items.first()? {
    Calcit::Import(import)
      if import.ns.as_ref() == crate::wasm::host::calcit::CORE_NS
        && matches!(import.def.as_ref(), "&fn:map" | "&fn:mappend" | "&fn:bind" | "&fn:apply") =>
    {
      let second_arity = if matches!(import.def.as_ref(), "&fn:bind" | "&fn:apply") {
        2
      } else {
        1
      };
      (format!("{}/{}", import.ns, import.def), 1, second_arity)
    }
    Calcit::Symbol { sym, info, .. }
      if info.at_ns.as_ref() == crate::wasm::host::calcit::CORE_NS
        && !local_types.contains_key(sym.as_ref())
        && !ctx.locals.contains_key(sym.as_ref())
        && !closures.contains_key(sym.as_ref())
        && matches!(sym.as_ref(), "&fn:map" | "&fn:mappend" | "&fn:bind" | "&fn:apply") =>
    {
      let second_arity = if matches!(sym.as_ref(), "&fn:bind" | "&fn:apply") { 2 } else { 1 };
      (format!("{}/{}", info.at_ns, sym), 1, second_arity)
    }
    Calcit::Method(name, MethodKind::Invoke(_)) if matches!(name.as_ref(), "map" | "mappend" | "bind" | "apply") => {
      let second_arity = if matches!(name.as_ref(), "bind" | "apply") { 2 } else { 1 };
      (format!("{}/&fn:{}", crate::wasm::host::calcit::CORE_NS, name), 1, second_arity)
    }
    _ => return None,
  };
  let f_closure = coerce_to_inline_closure_in_scope(ctx, items.get(1)?, first_arity, local_types, closures)?;
  let g_closure = coerce_to_inline_closure_in_scope(ctx, items.get(2)?, second_arity, local_types, closures)?;
  let definition = ctx.static_fn_defs.get(&target_def)?;
  if definition.params.len() != 2 {
    return None;
  }
  let inner_lambda = definition.body.last()?;
  let base_closure = capture_inline_closure_in_scope(ctx, inner_lambda, local_types, closures)?;
  let mut composed = (*base_closure).clone();
  for param in &definition.params {
    composed.captured_locals.remove(param);
    composed.captured_local_types.remove(param);
  }
  composed.captured_closures.insert(definition.params[0].clone(), f_closure);
  composed.captured_closures.insert(definition.params[1].clone(), g_closure);
  Some(Arc::new(composed))
}

pub(super) fn resolve_known_function_value(ctx: &WasmGenCtx, expr: &Calcit) -> Option<CalcitImport> {
  // Closure parameters can shadow captured scalar slots with the same name.
  if matches!(expr, Calcit::Local(local) if ctx.lambda_locals.contains_key(local.sym.as_ref()))
    || matches!(expr, Calcit::Symbol { sym, .. } if ctx.lambda_locals.contains_key(sym.as_ref()))
  {
    return None;
  }
  match expr {
    Calcit::Local(local) => ctx
      .locals
      .get(local.sym.as_ref())
      .and_then(|index| ctx.local_function_values.get(index))
      .cloned(),
    Calcit::Symbol { sym, .. } if ctx.locals.contains_key(sym.as_ref()) => ctx
      .locals
      .get(sym.as_ref())
      .and_then(|index| ctx.local_function_values.get(index))
      .cloned(),
    Calcit::Symbol { sym, info, .. } => {
      let qualified = format!("{}/{}", info.at_ns, sym);
      ctx.fn_index.contains_key(&qualified).then(|| CalcitImport {
        ns: info.at_ns.clone(),
        def: sym.clone(),
        info: Arc::new(ImportInfo::SameFile {
          at_def: info.at_def.clone(),
        }),
        def_id: None,
      })
    }
    Calcit::Import(import) => ctx
      .fn_index
      .contains_key(&format!("{}/{}", import.ns, import.def))
      .then(|| import.clone()),
    Calcit::Fn { info, .. } => info
      .def_ref
      .as_ref()
      .filter(|reference| {
        let qualified = format!("{}/{}", reference.def_ns, reference.def_name);
        let (arity, rest) = compute_fn_arity(info.args.as_ref());
        ctx.fn_index.contains_key(&qualified)
          && ctx.fn_arity.get(&qualified).copied() == Some(arity)
          && ctx.fn_has_rest.get(&qualified).copied() == rest
      })
      .map(|reference| CalcitImport {
        ns: reference.def_ns.clone(),
        def: reference.def_name.clone(),
        info: Arc::new(ImportInfo::SameFile { at_def: info.name.clone() }),
        def_id: None,
      }),
    _ => None,
  }
}

pub(super) fn inline_closure_tail(expr: &Calcit) -> (Vec<&Calcit>, &Calcit) {
  let mut effects = vec![];
  let mut tail = expr;
  while let Calcit::List(items) = tail {
    // Only unroll sequencing without bindings; named lets may change the closure's captures.
    if !matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)))
      || !matches!(items.get(1), Some(Calcit::List(pair)) if pair.is_empty())
      || items.len() < 3
    {
      break;
    }
    effects.extend(items.iter().skip(2).take(items.len() - 3));
    tail = items.get(items.len() - 1).expect("nonempty CoreLet body");
  }
  (effects, tail)
}

pub(super) fn emit_inline_closure_body_with_evidences(
  ctx: &mut WasmGenCtx,
  closure: &InlineClosure,
  param_locals: &[u32],
  param_evidences: &[Option<WasmTypeEvidence>],
) -> Result<(), String> {
  if closure.body.iter().any(check_uses_recur) {
    return Err("recur in a statically specialized closure is not yet supported in WASM codegen".into());
  }
  let args = param_locals
    .iter()
    .enumerate()
    .map(|(idx, local)| (InlineArgument::Value(*local), param_evidences.get(idx).and_then(|ev| ev.clone())))
    .collect();
  let bindings = bind_inline_closure_args(ctx, closure, args)?;
  emit_inline_closure_with_bindings(ctx, closure, bindings)
}

pub(super) fn emit_inline_closure_call(
  ctx: &mut WasmGenCtx,
  closure: &InlineClosure,
  args: &[Calcit],
  expansion_key: Option<&str>,
) -> Result<(), String> {
  if !closure.accepts(args.len()) {
    return Err(format!(
      "inline closure expects {} argument(s), got {}",
      closure.describe_arity(),
      args.len()
    ));
  }
  let uses_recur = closure.body.iter().any(check_uses_recur);
  if uses_recur && (closure.rest || closure.required != closure.params.len()) {
    return Err(
      "recur in a statically specialized closure with optional or rest parameters is not yet supported in WASM codegen".into(),
    );
  }

  let mut bound = Vec::with_capacity(args.len());
  for (index, arg) in args.iter().enumerate() {
    if let Some(arg_closure) = resolve_inline_closure(ctx, arg) {
      let needs_materialization = index < closure.positional()
        && closure.params.get(index).is_some_and(|param| {
          closure::closure_name_may_escape(param, &closure.body) || closure::inline_closure_requires_materialization(&arg_closure)
        });
      if needs_materialization {
        let local = closure::emit_materialize_inline_closure(ctx, &arg_closure, Some(arg))?;
        let mut materialized = (*arg_closure).clone();
        materialized.materialized_local = Some(local);
        bound.push((InlineArgument::Closure(Arc::new(materialized), Some(local)), None));
      } else {
        bound.push((InlineArgument::Closure(arg_closure, None), None));
      }
    } else {
      let annotation = infer_wasm_value_evidence(ctx, arg);
      let function_value = resolve_known_function_value(ctx, arg);
      let number_literal = resolve_known_number_literal(ctx, arg);
      emit_expr(ctx, arg)?;
      let idx = ctx.alloc_local();
      ctx.emit(Instruction::LocalSet(idx));
      // This fresh argument slot belongs to a non-recursive inline invocation;
      // `recur` may rebind it to another value.
      if let Some(definition) = function_value.filter(|_| !uses_recur) {
        ctx.local_function_values.insert(idx, definition);
      }
      if let Some(n) = number_literal.filter(|_| !uses_recur) {
        ctx.local_number_literals.insert(idx, n);
      }
      bound.push((InlineArgument::Value(idx), annotation));
    }
  }
  let bindings = bind_inline_closure_args(ctx, closure, bound)?;
  // Arguments are already evaluated: a nested call there is not recursion in
  // this body. Reuse the existing specialization stack only during expansion.
  if let Some(key) = expansion_key {
    if ctx.specialization_stack.iter().any(|active| active == key) {
      return Err(format!(
        "E_WASM_CALL_SPECIALIZATION: recursive specialization of `{key}` is not supported"
      ));
    }
    ctx.specialization_stack.push(key.to_owned());
  }
  let result = if uses_recur {
    emit_inline_closure_loop(ctx, closure, bindings)
  } else {
    emit_inline_closure_with_bindings(ctx, closure, bindings)
  };
  if expansion_key.is_some() {
    ctx.specialization_stack.pop();
  }
  result
}

/// Emit a fixed-arity recursive closure body as a specialized loop whose
/// parameters start from the call's argument evidence.
pub(super) fn emit_inline_closure_loop(
  ctx: &mut WasmGenCtx,
  closure: &InlineClosure,
  bindings: Vec<InlineBinding>,
) -> Result<(), String> {
  reject_non_tail_recur(&closure.body, "closure")?;
  let mut parameter_locals = Vec::with_capacity(bindings.len());
  let mut argument_types = Vec::with_capacity(bindings.len());
  for (index, (binding, evidence)) in bindings.iter().enumerate() {
    match (binding, evidence) {
      (InlineArgument::Value(local), Some(evidence)) => {
        parameter_locals.push(*local);
        argument_types.push(evidence.clone());
      }
      _ => {
        return Err(format!(
          "E_WASM_CALL_SPECIALIZATION: recur in a statically specialized closure requires value evidence for argument {}",
          index + 1
        ));
      }
    }
  }
  scoped_inline_closure(ctx, closure, bindings, |ctx| {
    emit_selected_recur_loop(ctx, &closure.params, parameter_locals, argument_types, &closure.body, &[])
  })
}

pub(super) fn emit_inline_closure_with_bindings(
  ctx: &mut WasmGenCtx,
  closure: &InlineClosure,
  bindings: Vec<InlineBinding>,
) -> Result<(), String> {
  scoped_inline_closure(ctx, closure, bindings, |ctx| emit_body(ctx, &closure.body))
}

/// Run `emit` in the closure's captured scope with its parameters bound.
pub(super) fn scoped_inline_closure(
  ctx: &mut WasmGenCtx,
  closure: &InlineClosure,
  bindings: Vec<InlineBinding>,
  emit: impl FnOnce(&mut WasmGenCtx) -> Result<(), String>,
) -> Result<(), String> {
  let caller_locals = std::mem::replace(&mut ctx.locals, closure.captured_locals.clone());
  let caller_local_types = std::mem::replace(&mut ctx.local_types, closure.captured_local_types.clone());
  let caller_closures = std::mem::replace(&mut ctx.lambda_locals, closure.captured_closures.clone());
  install_inline_closure_bindings(ctx, closure, bindings);
  let result = emit(ctx);
  ctx.locals = caller_locals;
  ctx.local_types = caller_local_types;
  ctx.lambda_locals = caller_closures;
  result
}

pub(super) fn resolve_static_specialization_types(
  ctx: &WasmGenCtx,
  definition: &StaticFnDef,
  args: &[Calcit],
) -> Option<Vec<WasmTypeEvidence>> {
  if definition.arg_types.len() != args.len() {
    return None;
  }
  let mut bindings = TypeBindings::new();
  // Retain actual evidence, including an intentionally open transported value.
  // The operation that consumes it (nil?, numeric ordering or trait dispatch)
  // must prove its own requirements; an unrelated parameter need not be closed.
  let mut actuals = args
    .iter()
    .map(|arg| infer_wasm_value_evidence(ctx, arg))
    .collect::<Option<Vec<_>>>()?;
  let mut inline_closures = Vec::new();
  for ((arg, expected), actual) in args.iter().zip(definition.arg_types.iter()).zip(actuals.iter_mut()) {
    if expected.resolve_to_fn().is_some()
      && let Some(closure) = resolve_inline_closure(ctx, inline_closure_tail(arg).1)
    {
      inline_closures.push(Some(closure));
      continue;
    }
    inline_closures.push(None);
    if !prove_wasm_arg_bindings(&actual.annotation, expected.as_ref(), &mut bindings) {
      return None;
    }
  }
  for ((expected, actual), maybe_closure) in definition.arg_types.iter().zip(actuals.iter_mut()).zip(inline_closures) {
    let Some(closure) = maybe_closure else {
      continue;
    };
    let expected_fn = expected.resolve_to_fn().expect("checked above");
    let mut unresolved_param_to_never = false;
    let param_evs = expected_fn
      .arg_types
      .iter()
      .map(|t| {
        let substituted = t.substitute_type_vars(&bindings);
        if substituted.contains_type_var() {
          unresolved_param_to_never = true;
        }
        let sub = replace_unbound_type_vars_with_never(&substituted);
        WasmTypeEvidence {
          storage: if type_evidence::contains_open_dynamic(&sub) {
            OpenStorage::Boxed
          } else {
            OpenStorage::Unspecified
          },
          ..WasmTypeEvidence::contract(sub)
        }
      })
      .collect::<Vec<_>>();
    if !unresolved_param_to_never
      && let Some(ret_ev) = infer_inline_closure_result_with_evidences(ctx, &closure, &param_evs, &mut HashSet::new())
    {
      let _ = ret_ev.annotation.prove_available_bindings(&expected_fn.return_type, &mut bindings);
      let resolved_fn = crate::wasm::host::calcit::CalcitFnTypeAnnotation {
        arg_types: param_evs.iter().map(|ev| ev.annotation.clone()).collect(),
        return_type: ret_ev.annotation,
        rest_type: expected_fn
          .rest_type
          .as_ref()
          .map(|t| replace_unbound_type_vars_with_never(&t.substitute_type_vars(&bindings))),
        generics: Arc::new(vec![]),
        where_bounds: Arc::new(vec![]),
        ..(*expected_fn).clone()
      };
      actual.annotation = Arc::new(CalcitTypeAnnotation::Fn(Arc::new(resolved_fn)));
    }
  }

  fn widens_closed_element_to_dynamic(actual: &Arc<CalcitTypeAnnotation>, expected: &Arc<CalcitTypeAnnotation>) -> bool {
    let actual = CalcitTypeAnnotation::expand_schema_alias(actual);
    let expected = CalcitTypeAnnotation::expand_schema_alias(expected);
    if matches!(expected.as_ref(), CalcitTypeAnnotation::Dynamic)
      && !matches!(actual.as_ref(), CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Never)
    {
      return true;
    }
    match (actual.as_ref(), expected.as_ref()) {
      (CalcitTypeAnnotation::List(a), CalcitTypeAnnotation::List(e)) | (CalcitTypeAnnotation::Set(a), CalcitTypeAnnotation::Set(e)) => {
        widens_closed_element_to_dynamic(a, e)
      }
      (CalcitTypeAnnotation::Map(ak, av), CalcitTypeAnnotation::Map(ek, ev)) => {
        widens_closed_element_to_dynamic(ak, ek) || widens_closed_element_to_dynamic(av, ev)
      }
      (CalcitTypeAnnotation::Tuple(items), CalcitTypeAnnotation::List(e)) => {
        items.iter().any(|item| widens_closed_element_to_dynamic(item, e))
      }
      (CalcitTypeAnnotation::Tuple(a_items), CalcitTypeAnnotation::Tuple(e_items)) => a_items
        .iter()
        .zip(e_items.iter())
        .any(|(a, e)| widens_closed_element_to_dynamic(a, e)),
      _ => false,
    }
  }

  Some(
    actuals
      .into_iter()
      .zip(definition.arg_types.iter())
      .map(|(actual, expected)| {
        let substituted = replace_unbound_type_vars_with_never(&expected.substitute_type_vars(&bindings));
        if matches!(
          actual.annotation.as_ref(),
          CalcitTypeAnnotation::Tuple(_)
            | CalcitTypeAnnotation::List(_)
            | CalcitTypeAnnotation::Set(_)
            | CalcitTypeAnnotation::Map(_, _)
        ) && !substituted.contains_type_var()
          && actual.annotation.is_proven_for(&substituted)
          && !substituted.is_proven_for(&actual.annotation)
          && !matches!(substituted.as_ref(), CalcitTypeAnnotation::Dynamic)
          && !widens_closed_element_to_dynamic(&actual.annotation, &substituted)
        {
          WasmTypeEvidence {
            annotation: substituted,
            ..actual
          }
        } else {
          actual
        }
      })
      .collect(),
  )
}

pub(super) fn nominal_option_none_expression() -> Result<Calcit, String> {
  let Calcit::Enum(none) = crate::wasm::host::builtins::option_value::none().map_err(|error| error.to_string())? else {
    unreachable!("the core Option helper returns a nominal enum value")
  };
  let definition = none.sum_type.expect("the core Option value retains its definition");
  Ok(Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeNamedEnumNew),
    Calcit::EnumDef(definition),
    Calcit::tag("none"),
  ]))
}

pub(super) fn nominal_option_some_expression(payload: Calcit) -> Result<Calcit, String> {
  let Calcit::Enum(none) = crate::wasm::host::builtins::option_value::none().map_err(|error| error.to_string())? else {
    unreachable!("the core Option helper returns a nominal enum value")
  };
  let definition = none.sum_type.expect("the core Option value retains its definition");
  Ok(Calcit::from(vec![
    Calcit::Proc(CalcitProc::NativeNamedEnumNew),
    Calcit::EnumDef(definition),
    Calcit::tag("some"),
    payload,
  ]))
}

pub(super) fn expr_is_definitely_nil_in_ctx(ctx: &WasmGenCtx, expr: &Calcit) -> bool {
  matches!(expr, Calcit::Nil)
    || infer_wasm_static_type(ctx, expr)
      .is_some_and(|ty| matches!(CalcitTypeAnnotation::expand_schema_alias(&ty).as_ref(), CalcitTypeAnnotation::Nil))
}

pub(super) fn wrap_nil_expr_as_none(expr: &Calcit) -> Result<Calcit, String> {
  let none = nominal_option_none_expression()?;
  if matches!(expr, Calcit::Nil) {
    return Ok(none);
  }
  // Preserve side effects or runtime failures inside definitely-nil forms
  // (e.g. `(&let () (println ...) nil)`) before returning `Option :none`.
  Ok(Calcit::from(vec![
    Calcit::Syntax(CalcitSyntax::CoreLet, Arc::from(crate::wasm::host::calcit::CORE_NS)),
    Calcit::from(Vec::<Calcit>::new()),
    expr.clone(),
    none,
  ]))
}

pub(super) fn lower_nil_to_option_target(ctx: &WasmGenCtx, arg: &Calcit) -> Result<Option<Calcit>, String> {
  if expr_is_definitely_nil_in_ctx(ctx, arg) {
    return wrap_nil_expr_as_none(arg).map(Some);
  }
  if let Calcit::List(items) = arg
    && matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::If, _)))
    && matches!(items.len(), 3 | 4)
  {
    let cond = items[1].clone();
    let Some(then_lowered) = lower_nil_to_option_target(ctx, &items[2])? else {
      return Ok(None);
    };
    let else_lowered = match items.get(3) {
      Some(branch) => match lower_nil_to_option_target(ctx, branch)? {
        Some(lowered) => lowered,
        None => return Ok(None),
      },
      None => nominal_option_none_expression()?,
    };
    return Ok(Some(Calcit::from(vec![
      Calcit::Syntax(CalcitSyntax::If, Arc::from(crate::wasm::host::calcit::CORE_NS)),
      cond,
      then_lowered,
      else_lowered,
    ])));
  }
  if let Some(ty) = infer_wasm_static_type(ctx, arg) {
    let expanded = expand_wasm_value_type(&ty);
    if !nil_type_evidence_is_open(expanded.as_ref())
      && !matches!(expanded.as_ref(), CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Nullable(..))
    {
      return nominal_option_some_expression(arg.clone()).map(Some);
    }
  }
  Ok(None)
}

pub(super) fn is_direct_nil_to_option_call_on_var(expr: &Calcit, var_name: &str) -> bool {
  let Calcit::List(items) = expr else {
    return false;
  };
  if items.len() != 2 {
    return false;
  }
  let is_nil_to_option = match &items[0] {
    Calcit::Import(import) => import.ns.as_ref() == crate::wasm::host::calcit::CORE_NS && import.def.as_ref() == "nil->option",
    Calcit::Symbol { sym, info, .. } => info.at_ns.as_ref() == crate::wasm::host::calcit::CORE_NS && sym.as_ref() == "nil->option",
    _ => false,
  };
  if !is_nil_to_option {
    return false;
  }
  match &items[1] {
    Calcit::Local(local) => local.sym.as_ref() == var_name,
    Calcit::Symbol { sym, .. } => sym.as_ref() == var_name,
    _ => false,
  }
}

pub(super) fn try_emit_direct_niche_option_i32(
  ctx: &mut WasmGenCtx,
  expr: &Calcit,
) -> Result<Option<(u32, Arc<CalcitTypeAnnotation>)>, String> {
  let Calcit::List(items) = expr else {
    return Ok(None);
  };
  let Some(head) = items.first() else {
    return Ok(None);
  };
  if matches!(head, Calcit::Syntax(CalcitSyntax::AssertType, _)) && items.len() >= 2 {
    return try_emit_direct_niche_option_i32(ctx, &items[1]);
  }
  let is_struct_nth = matches!(head, Calcit::Proc(CalcitProc::NativeStructNth))
    || matches!(head, Calcit::Import(imp) if imp.ns.as_ref() == "calcit.core" && imp.def.as_ref() == "&struct:nth");
  if is_struct_nth
    && items.len() >= 3
    && let Calcit::Number(n) = &items[2]
    && n.is_finite()
    && *n >= 0.0
    && n.fract() == 0.0
  {
    let idx = *n as usize;
    if let Some(struct_def) = infer_wasm_static_type(ctx, &items[1]).and_then(|ty| ty.resolve_to_struct())
      && let Ok(layout_id) = ctx.struct_layouts.id(&struct_def)
      && let Ok(layout) = ctx.struct_layouts.layout_by_id(layout_id).cloned()
      && let Some(&field_layout) = layout.fields.get(idx)
      && field_layout.kind == StructFieldKind::OptionHeapPtrI32
      && let Some(field_ty) = struct_def.field_types.get(idx)
      && let Some(inner_ty) = option_niche_inner(&qualify_for_definition_ref(field_ty, struct_def.definition_ref.as_deref()))
    {
      let ptr_local = emit_ptr_to_i32(ctx, &items[1])?;
      let raw_opt = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(ptr_local));
      ctx.emit(Instruction::I32Load(mem_arg_i32(u64::from(field_layout.offset))));
      ctx.emit(Instruction::LocalSet(raw_opt));
      return Ok(Some((raw_opt, inner_ty)));
    }
  }

  let is_enum_nth = matches!(head, Calcit::Proc(CalcitProc::NativeEnumNth))
    || matches!(head, Calcit::Import(imp) if imp.ns.as_ref() == "calcit.core" && imp.def.as_ref() == "&enum:nth");
  if is_enum_nth
    && items.len() == 3
    && let Calcit::Number(n) = &items[2]
    && n.is_finite()
    && *n >= 1.0
    && n.fract() == 0.0
    && *n <= f64::from(u16::MAX)
  {
    let idx = *n as usize;
    let payload_idx = idx - 1;
    if let Some(enum_def) = infer_wasm_static_type(ctx, &items[1]).and_then(|ty| ty.resolve_to_enum())
      && enum_def.generics().is_empty()
    {
      let def_ref = enum_def.definition_ref().map(|r| r.as_ref());
      let mut common: Option<(u32, Arc<CalcitTypeAnnotation>)> = None;
      let mut all_match = false;
      for variant in enum_def.variants() {
        if variant.payload_types().len() <= payload_idx {
          continue;
        }
        let Some((_, layout)) = ctx
          .enum_layouts
          .get_for_def(&enum_def, variant.tag.ref_str(), variant.payload_types().len())
        else {
          all_match = false;
          break;
        };
        let field_layout = layout.fields[payload_idx];
        if field_layout.kind != StructFieldKind::OptionHeapPtrI32 {
          all_match = false;
          break;
        }
        let qualified = qualify_for_definition_ref(&variant.payload_types()[payload_idx], def_ref);
        let Some(inner_ty) = option_niche_inner(&qualified) else {
          all_match = false;
          break;
        };
        match &common {
          None => {
            common = Some((field_layout.offset, inner_ty));
            all_match = true;
          }
          Some((prev_off, prev_ty)) if *prev_off == field_layout.offset && *prev_ty == inner_ty => {}
          Some(_) => {
            all_match = false;
            break;
          }
        }
      }
      if all_match && let Some((offset, inner_ty)) = common {
        let ptr_local = emit_ptr_to_i32(ctx, &items[1])?;
        ctx.emit(Instruction::LocalGet(ptr_local));
        ctx.emit(Instruction::I32Load16U(mem_arg_i16(0)));
        ctx.emit(Instruction::I32Const(idx as i32));
        ctx.emit(Instruction::I32LtU);
        ctx.begin_block_if();
        ctx.emit(Instruction::Unreachable);
        ctx.emit(Instruction::End);

        let raw_opt = ctx.alloc_local_typed(ValType::I32);
        ctx.emit(Instruction::LocalGet(ptr_local));
        ctx.emit(Instruction::I32Load16U(mem_arg_i16(2)));
        ctx.emit(Instruction::I32Eqz);
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
        ctx.emit(Instruction::LocalGet(ptr_local));
        ctx.emit(Instruction::F64Load(mem_arg_f64((idx * 8) as u64)));
        ctx.emit(Instruction::I32TruncF64U);
        ctx.call_rt("__rt_option_to_niche_ptr");
        ctx.emit(Instruction::Else);
        ctx.emit(Instruction::LocalGet(ptr_local));
        ctx.emit(Instruction::I32Load(mem_arg_i32(u64::from(offset))));
        ctx.emit(Instruction::End);
        ctx.emit(Instruction::LocalSet(raw_opt));
        return Ok(Some((raw_opt, inner_ty)));
      }
    }
  }

  Ok(None)
}

pub(super) fn try_emit_direct_niche_option_call(
  ctx: &mut WasmGenCtx,
  qualified: &str,
  args: &[Calcit],
  dst_repr: NativeValRepr,
) -> Result<bool, String> {
  match (qualified, args.len()) {
    ("calcit.core/option:some?", 1) => {
      if let Some((raw_opt, _)) = try_emit_direct_niche_option_i32(ctx, &args[0])? {
        ctx.emit(Instruction::LocalGet(raw_opt));
        ctx.emit(Instruction::I32Const(0));
        ctx.emit(Instruction::I32Ne);
        emit_convert_repr(ctx, NativeValRepr::BoolI32, dst_repr);
        return Ok(true);
      }
    }
    ("calcit.core/option:none?", 1) => {
      if let Some((raw_opt, _)) = try_emit_direct_niche_option_i32(ctx, &args[0])? {
        ctx.emit(Instruction::LocalGet(raw_opt));
        ctx.emit(Instruction::I32Eqz);
        emit_convert_repr(ctx, NativeValRepr::BoolI32, dst_repr);
        return Ok(true);
      }
    }
    ("calcit.core/option:unwrap", 1) => {
      if let Some((raw_opt, _)) = try_emit_direct_niche_option_i32(ctx, &args[0])? {
        ctx.emit(Instruction::LocalGet(raw_opt));
        ctx.emit(Instruction::I32Eqz);
        ctx.begin_block_if();
        ctx.emit(Instruction::Unreachable);
        ctx.emit(Instruction::End);
        ctx.emit(Instruction::LocalGet(raw_opt));
        emit_convert_repr(ctx, NativeValRepr::HeapPtrI32, dst_repr);
        return Ok(true);
      }
    }
    ("calcit.core/option:unwrap-or", 2) => {
      if let Some((raw_opt, _)) = try_emit_direct_niche_option_i32(ctx, &args[0])? {
        let fallback = ctx.alloc_local_typed(dst_repr.val_type());
        emit_expr_as_repr(ctx, &args[1], dst_repr)?;
        ctx.emit(Instruction::LocalSet(fallback));
        ctx.emit(Instruction::LocalGet(raw_opt));
        ctx.emit(Instruction::I32Eqz);
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(dst_repr.val_type())));
        ctx.emit(Instruction::LocalGet(fallback));
        ctx.emit(Instruction::Else);
        ctx.emit(Instruction::LocalGet(raw_opt));
        emit_convert_repr(ctx, NativeValRepr::HeapPtrI32, dst_repr);
        ctx.emit(Instruction::End);
        return Ok(true);
      }
    }
    _ => {}
  }
  Ok(false)
}

#[derive(Clone)]
pub(super) struct Instance {
  pub(super) index: u32,
  pub(super) qualified: String,
  parent: Option<u32>,
  pub(super) types: Vec<WasmTypeEvidence>,
}

#[derive(Default)]
pub(super) struct Instances {
  pub(super) next: Rc<RefCell<u32>>,
  pub(super) entries: Vec<Instance>,
}

// A recursive descent from Map<K, V> to V (or from List<T> to T) consumes a
// finite part of the static type. Unchanged siblings cannot offset the decrease.
fn is_component_type(outer: &CalcitTypeAnnotation, inner: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  let contains = |child: &Arc<T>| child.as_ref() == inner || is_component_type(child, inner);
  match outer {
    T::List(item) | T::Set(item) => contains(item),
    T::Map(key, value) => contains(key) || contains(value),
    T::Tuple(items) | T::Struct(_, items) | T::Enum(_, items) | T::TypeRef(_, items) => items.iter().any(contains),
    _ => false,
  }
}

fn contains_literal_field(parent: &BTreeMap<String, LiteralField>, child: &WasmTypeEvidence) -> bool {
  parent.values().any(|field| {
    (field.ty == child.annotation && field.fields == child.literal_fields)
      || (child.literal_fields.is_none() && is_component_type(&field.ty, &child.annotation))
      || field.fields.as_ref().is_some_and(|nested| contains_literal_field(nested, child))
  })
}

fn signature_strictly_decreases(outer: &[WasmTypeEvidence], inner: &[WasmTypeEvidence]) -> bool {
  let mut decreased = false;
  if outer.len() != inner.len() {
    return false;
  }
  for (before, after) in outer.iter().zip(inner) {
    // A nested map may have the same open Map annotation as its parent.
    // Its literal field tree is finite and the specialised child is a proper subtree.
    if let Some(parent) = &before.literal_fields
      && before.literal_fields != after.literal_fields
      && contains_literal_field(parent, after)
    {
      decreased = true;
      continue;
    }
    if before.literal_fields != after.literal_fields && before.annotation == after.annotation {
      return false;
    }
    if before.annotation != after.annotation {
      // A known enum constructor also proves its terminal payload types, even
      // when the nominal declaration gives those fields a Dynamic contract.
      let terminal_field = (proven_scalar_kind(&after.annotation).is_some()
        || matches!(after.annotation.as_ref(), CalcitTypeAnnotation::String))
        && before.enum_slots.as_ref().is_some_and(|slots| {
          slots
            .fixed_slots()
            .is_some_and(|fields| fields.iter().skip(1).any(|field| field.ty == after.annotation))
        });
      if !terminal_field && !is_component_type(&before.annotation, &after.annotation) {
        return false;
      }
      decreased = true;
    }
  }
  decreased
}

impl Instances {
  fn reserve(&mut self, parent: Option<u32>, qualified: &str, types: Vec<WasmTypeEvidence>) -> Result<u32, String> {
    if let Some(entry) = self.entries.iter().find(|e| {
      e.qualified == qualified && e.types.len() == types.len() && e.types.iter().zip(&types).all(|(a, b)| same_instance_evidence(a, b))
    }) {
      return Ok(entry.index);
    }
    let mut ancestor = parent;
    while let Some(entry) = ancestor.and_then(|index| self.entries.iter().find(|entry| entry.index == index)) {
      if entry.qualified == qualified && !signature_strictly_decreases(&entry.types, &types) {
        if entry
          .types
          .iter()
          .zip(&types)
          .all(|(before, after)| before.annotation == after.annotation)
        {
          return Err(format!(
            "E_WASM_CALL_SPECIALIZATION: recursive instance of `{qualified}` changes its argument evidence for the same type signature"
          ));
        }
        let signature = |args: &[WasmTypeEvidence]| {
          args
            .iter()
            .map(|arg| arg.annotation.to_brief_string())
            .collect::<Vec<_>>()
            .join(", ")
        };
        return Err(format!(
          "E_WASM_CALL_SPECIALIZATION: recursive instance of `{qualified}` changes its type arguments from ({}) to ({})",
          signature(&entry.types),
          signature(&types)
        ));
      }
      ancestor = entry.parent;
    }
    let mut next = self.next.borrow_mut();
    let index = *next;
    *next += 1;
    self.entries.push(Instance {
      index,
      qualified: qualified.to_owned(),
      parent,
      types,
    });
    Ok(index)
  }
}

pub(super) fn compile_instance(instance: &Instance, env: &WasmCompileEnv) -> Result<CompiledFn, String> {
  let def = &env.static_fn_defs[&instance.qualified];
  let mut ctx = WasmGenCtx::new(def.params.len() as u32, env.clone());
  ctx.source_fn_index = Some(instance.index);
  ctx.enclosing_instance = Some(instance.index);
  let (namespace, _) = instance
    .qualified
    .rsplit_once('/')
    .ok_or("recursive instance needs a qualified definition")?;
  namespace.clone_into(&mut ctx.source_ns);
  ctx.specialization_stack.push(instance.qualified.clone());
  let parameter_locals: Vec<u32> = (0..def.params.len() as u32).collect();
  ctx.arg_indices.clone_from(&parameter_locals);
  for (index, (name, ty)) in def.params.iter().zip(&instance.types).enumerate() {
    ctx.locals.insert(name.clone(), index as u32);
    ctx.local_types.insert(name.clone(), ty.clone());
  }
  if def.body.iter().any(check_uses_recur) {
    reject_non_tail_recur(&def.body, &instance.qualified)?;
    emit_selected_recur_loop(
      &mut ctx,
      &def.params,
      parameter_locals,
      instance.types.clone(),
      &def.body,
      &def.arg_types,
    )?;
  } else {
    emit_body(&mut ctx, &def.body)?;
  }
  Ok(CompiledFn {
    export_name: None,
    params: vec![ValType::F64; def.params.len()],
    results: vec![ValType::F64],
    locals: ctx.extra_locals,
    instructions: ctx.instructions,
  })
}

// Scalar origins, collection members, and codec hints can change the emitted body
// even when the surface annotation is identical.
fn same_instance_evidence(a: &WasmTypeEvidence, b: &WasmTypeEvidence) -> bool {
  a == b
    && a.scalar_origin == b.scalar_origin
    && a.codec_hint == b.codec_hint
    && a.known_function == b.known_function
    && a.set_member_types == b.set_member_types
    && a.storage == b.storage
    && a.enum_slots == b.enum_slots
    && a.list_element_types == b.list_element_types
    && a.literal_fields == b.literal_fields
    && a.element_constructor == b.element_constructor
}

fn is_closed_literal_field(field: &LiteralField) -> bool {
  is_closed_instance_type(&field.ty)
    || field
      .fields
      .as_ref()
      .is_some_and(|fields| fields.values().all(is_closed_literal_field))
}

fn is_closed_instance_type(ty: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  match ty {
    T::Tuple(items) => items.iter().all(|item| is_closed_instance_type(item)),
    T::Struct(_, args) | T::Enum(_, args) | T::TypeRef(_, args) => {
      args.iter().all(|arg| is_closed_instance_type(arg)) && !ty.contains_type_var() && nominal_type_def_ref(ty).is_some()
    }
    T::List(inner) | T::Set(inner) | T::Ref(inner) => is_closed_instance_type(inner),
    T::Map(key, value) => is_closed_instance_type(key) && is_closed_instance_type(value),
    T::Fn(sig) => {
      !ty.contains_type_var()
        && sig.arg_types.iter().all(|arg| is_closed_instance_type(arg))
        && is_closed_instance_type(&sig.return_type)
        && sig.rest_type.as_deref().is_none_or(is_closed_instance_type)
    }
    T::Number | T::Numeric(_) | T::Bool | T::Nil | T::Unit | T::String | T::Tag | T::Symbol => true,
    _ => !ty.contains_type_var() && nominal_type_def_ref(ty).is_some(),
  }
}

fn is_canonical_boxed_type(ty: &CalcitTypeAnnotation) -> bool {
  use CalcitTypeAnnotation as T;
  match ty {
    T::Dynamic | T::DynFn => true,
    T::Tuple(items) => items.iter().all(|item| is_canonical_boxed_type(item)),
    T::Struct(_, args) | T::Enum(_, args) | T::TypeRef(_, args) => {
      args.iter().all(|arg| is_canonical_boxed_type(arg)) && !ty.contains_type_var() && nominal_type_def_ref(ty).is_some()
    }
    T::List(inner) | T::Set(inner) | T::Ref(inner) => is_canonical_boxed_type(inner),
    T::Map(key, value) => is_canonical_boxed_type(key) && is_canonical_boxed_type(value),
    T::Fn(sig) => {
      !ty.contains_type_var()
        && sig.arg_types.iter().all(|arg| is_canonical_boxed_type(arg))
        && is_canonical_boxed_type(&sig.return_type)
        && sig.rest_type.as_deref().is_none_or(is_canonical_boxed_type)
    }
    T::Number | T::Numeric(_) | T::Bool | T::Nil | T::Unit | T::String | T::Tag | T::Symbol => true,
    _ => !ty.contains_type_var() && nominal_type_def_ref(ty).is_some(),
  }
}

fn canonicalize_nominal_annotation(ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  use CalcitTypeAnnotation as T;
  let expanded = expand_wasm_value_type(ty);
  match expanded.as_ref() {
    T::List(inner) => Arc::new(T::List(canonicalize_nominal_annotation(inner))),
    T::Set(inner) => Arc::new(T::Set(canonicalize_nominal_annotation(inner))),
    T::Map(k, v) => Arc::new(T::Map(canonicalize_nominal_annotation(k), canonicalize_nominal_annotation(v))),
    T::Tuple(slots) => Arc::new(T::Tuple(Arc::new(slots.iter().map(canonicalize_nominal_annotation).collect()))),
    T::Ref(inner) => Arc::new(T::Ref(canonicalize_nominal_annotation(inner))),
    T::Enum(def, args) => Arc::new(T::Enum(
      def.clone(),
      Arc::new(args.iter().map(canonicalize_nominal_annotation).collect()),
    )),
    T::Struct(def, args) => Arc::new(T::Struct(
      def.clone(),
      Arc::new(args.iter().map(canonicalize_nominal_annotation).collect()),
    )),
    T::TypeRef(_, args) => {
      let norm_args: Arc<Vec<Arc<T>>> = Arc::new(args.iter().map(canonicalize_nominal_annotation).collect());
      if let Some(def) = expanded.resolve_to_enum() {
        Arc::new(T::Enum(Arc::new(def), norm_args))
      } else if let Some(def) = expanded.resolve_to_struct() {
        Arc::new(T::Struct(Arc::new(def), norm_args))
      } else {
        expanded
      }
    }
    _ => expanded,
  }
}

fn canonicalize_boxed_annotation(ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  use CalcitTypeAnnotation as T;
  let expanded = expand_wasm_value_type(ty);
  match expanded.as_ref() {
    T::Dynamic | T::TypeVar(_) | T::TypeSlot(_) => DYNAMIC_TYPE.clone(),
    T::List(inner) => Arc::new(T::List(canonicalize_boxed_annotation(inner))),
    T::Set(inner) => Arc::new(T::Set(canonicalize_boxed_annotation(inner))),
    T::Map(k, v) => Arc::new(T::Map(canonicalize_boxed_annotation(k), canonicalize_boxed_annotation(v))),
    T::Tuple(slots) => Arc::new(T::Tuple(Arc::new(slots.iter().map(canonicalize_boxed_annotation).collect()))),
    T::Fn(sig) => Arc::new(T::Fn(Arc::new(crate::wasm::host::calcit::CalcitFnTypeAnnotation {
      arg_types: sig.arg_types.iter().map(canonicalize_boxed_annotation).collect(),
      return_type: canonicalize_boxed_annotation(&sig.return_type),
      rest_type: sig.rest_type.as_ref().map(canonicalize_boxed_annotation),
      generics: Arc::new(vec![]),
      where_bounds: Arc::new(vec![]),
      ..(**sig).clone()
    }))),
    T::Enum(def, args) => Arc::new(T::Enum(
      def.clone(),
      Arc::new(args.iter().map(canonicalize_boxed_annotation).collect()),
    )),
    T::Struct(def, args) => Arc::new(T::Struct(
      def.clone(),
      Arc::new(args.iter().map(canonicalize_boxed_annotation).collect()),
    )),
    T::TypeRef(_, args) => {
      let norm_args = Arc::new(args.iter().map(canonicalize_boxed_annotation).collect());
      if let Some(def) = expanded.resolve_to_enum() {
        Arc::new(T::Enum(Arc::new(def), norm_args))
      } else if let Some(def) = expanded.resolve_to_struct() {
        Arc::new(T::Struct(Arc::new(def), norm_args))
      } else {
        expanded
      }
    }
    _ => ty.clone(),
  }
}

fn canonical_boxed_arg_evidence(
  expected: &Arc<CalcitTypeAnnotation>,
  actual: &WasmTypeEvidence,
  widen_type_vars: bool,
) -> WasmTypeEvidence {
  let exp_ty = expand_wasm_value_type(expected);
  let act_ty = expand_wasm_value_type(&actual.annotation);
  if matches!(exp_ty.as_ref(), CalcitTypeAnnotation::List(_)) && matches!(act_ty.as_ref(), CalcitTypeAnnotation::Tuple(_)) {
    return WasmTypeEvidence {
      storage: OpenStorage::Boxed,
      ..WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone())))
    };
  }
  if matches!(act_ty.as_ref(), CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn) && !act_ty.contains_type_var() {
    return WasmTypeEvidence::contract(canonicalize_boxed_annotation(&act_ty));
  }
  if type_evidence::contains_open_dynamic(expected) || (widen_type_vars && expected.contains_type_var()) {
    WasmTypeEvidence {
      storage: OpenStorage::Boxed,
      ..WasmTypeEvidence::contract(canonicalize_boxed_annotation(expected))
    }
  } else if actual.storage.has_boxed_slots() && type_evidence::contains_open_dynamic(&actual.annotation) {
    WasmTypeEvidence {
      storage: OpenStorage::Boxed,
      ..WasmTypeEvidence::contract(canonicalize_boxed_annotation(&actual.annotation))
    }
  } else if !expected.contains_type_var()
    && !matches!(expand_wasm_value_type(expected).as_ref(), CalcitTypeAnnotation::AnonymousEnum)
    && !type_evidence::contains_open_dynamic(expected)
    && (expected.resolve_to_enum().is_some() || expected.resolve_to_struct().is_some())
  {
    WasmTypeEvidence::contract(canonicalize_nominal_annotation(expected))
  } else {
    let mut normalized = actual.clone();
    normalized.annotation = canonicalize_nominal_annotation(&normalized.annotation);
    normalized
  }
}

pub(super) fn emit_specialized_static_call(ctx: &mut WasmGenCtx, qualified: &str, args: &[Calcit]) -> Result<bool, String> {
  if try_emit_direct_niche_option_call(ctx, qualified, args, NativeValRepr::F64)? {
    return Ok(true);
  }
  let Some(definition) = ctx.static_fn_defs.get(qualified).cloned() else {
    return Ok(false);
  };

  let optional = crate::wasm::host::calcit::trailing_option_arg_count(&definition.arg_types, definition.params.len());
  let completed_args =
    if definition.fixed_arity && args.len() < definition.params.len() && args.len() >= definition.params.len() - optional {
      // Complete the language's trailing Option convention before selecting a
      // specialization. Legacy `?` parameters still use their existing nil path.
      let mut completed = args.to_vec();
      completed.resize(definition.params.len(), nominal_option_none_expression()?);
      Some(completed)
    } else {
      None
    };
  if ctx.specialization_stack.is_empty() && ctx.source_fn_index.is_some() && ctx.source_fn_index == ctx.fn_index.get(qualified).copied()
  {
    if let Some(completed) = completed_args.as_deref() {
      let function = *ctx
        .fn_index
        .get(qualified)
        .ok_or_else(|| format!("unknown function: {qualified}"))?;
      emit_direct_fn_call(ctx, function, completed.len() as u32, None, completed, NativeValRepr::F64)?;
      return Ok(true);
    }
    return Ok(false);
  }
  let packed_rest_args = if !definition.fixed_arity
    && let Some(fixed) = definition.rest_arity
    && args.len() >= fixed
    && !args.iter().any(|arg| matches!(arg, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
  {
    let mut packed = args[..fixed].to_vec();
    let mut rest_list = Vec::with_capacity(args.len() - fixed + 1);
    rest_list.push(Calcit::Proc(CalcitProc::List));
    rest_list.extend_from_slice(&args[fixed..]);
    packed.push(Calcit::from(rest_list));
    Some(packed)
  } else {
    None
  };
  let arity_ok = definition.fixed_arity || packed_rest_args.is_some();
  let args = packed_rest_args.as_deref().or(completed_args.as_deref()).unwrap_or(args);

  let known_enum_shape = enum_shape_parameters(&definition).any(|index| {
    args
      .get(index)
      .and_then(|arg| infer_wasm_value_evidence(ctx, arg))
      .is_some_and(|value| value.enum_slots.is_some() || value.has_nominal_enum_type())
  });
  let carries_open_storage = arity_ok
    && args.iter().any(|arg| {
      infer_wasm_value_evidence(ctx, arg).is_some_and(|ev| {
        ev.storage != OpenStorage::Unspecified || ev.enum_slots.as_ref().is_some_and(EnumConstructorShape::has_boxed_scalar)
      })
    });
  let instantiates_open_nominal_generic = arity_ok
    && definition.recursive_name.is_none()
    && definition.arg_types.iter().any(|ty| ty.contains_type_var())
    && args.iter().any(|arg| {
      infer_wasm_value_evidence(ctx, arg).is_some_and(|ev| {
        (ev.annotation.resolve_to_enum().is_some() || ev.annotation.resolve_to_struct().is_some())
          && type_evidence::contains_open_dynamic(&ev.annotation)
      })
    });
  let def_has_open_dynamic_param =
    definition.arg_types.iter().any(type_evidence::contains_open_dynamic) || definition.open_dynamic_cycle;
  let needs_nil_specialization = definition_requires_nil_specialization(&definition)
    || known_enum_shape
    || carries_open_storage
    || instantiates_open_nominal_generic
    || (definition.recursive_name.is_some() && def_has_open_dynamic_param);
  let needs_trait_specialization = definition_requires_trait_specialization(&definition);
  let nil_argument_types = if needs_nil_specialization {
    Some(resolve_static_specialization_types(ctx, &definition, args).ok_or_else(|| {
      format!("E_WASM_NIL_TYPE_EVIDENCE: `{qualified}` requires concrete argument types so nil can be distinguished from false and 0")
    })?)
  } else {
    None
  };
  let trait_argument_types = if needs_trait_specialization && nil_argument_types.is_none() {
    Some(resolve_static_specialization_types(ctx, &definition, args).ok_or_else(|| {
      format!("E_WASM_TRAIT_TYPE_EVIDENCE: `{qualified}` requires concrete argument types to select a trait implementation")
    })?)
  } else {
    None
  };
  // A nominal data contract alone does not identify its attached impls for non-coherent types.
  // Preserve the actual argument's identity only when needed.
  let method_argument_types = if (definition.method_sensitive || definition.trait_sensitive)
    && arity_ok
    && (definition.recursive_name.is_some() || !ctx.specialization_stack.iter().any(|active| active == qualified))
    && nil_argument_types.is_none()
    && trait_argument_types.is_none()
  {
    resolve_static_specialization_types(ctx, &definition, args).filter(|actuals| {
      actuals.iter().zip(definition.arg_types.iter()).any(|(actual, expected)| {
        actual.exact_impls
          && (actual.annotation.resolve_to_enum().is_some() || actual.annotation.resolve_to_struct().is_some())
          && !(!expected.contains_type_var()
            && is_statically_coherent_nominal(ctx, &actual.annotation)
            && is_statically_coherent_nominal(ctx, expected))
      })
    })
  } else {
    None
  };

  let uses_recur = definition.body.iter().any(check_uses_recur);
  let can_inline_callbacks = !uses_recur
    && arity_ok
    && definition.params.len() == args.len()
    && !ctx.specialization_stack.iter().any(|active| active == qualified);
  let closure_args = args
    .iter()
    .enumerate()
    .map(|(index, arg)| {
      if !can_inline_callbacks {
        return None;
      }
      let (effects, tail) = inline_closure_tail(arg);
      let closure = resolve_inline_closure(ctx, tail)?;
      let expected_arity = definition.callback_arities.get(&index)?;
      closure.accepts(*expected_arity).then_some((effects, tail))
    })
    .collect::<Vec<_>>();
  // A known callback also needs call-site specialization when no scalar or
  // trait proof requires it. Its signature alone cannot identify the target.
  let known_callback = !uses_recur
    && arity_ok
    && definition.params.len() == args.len()
    && !ctx.specialization_stack.iter().any(|active| active == qualified)
    && definition
      .callback_arities
      .keys()
      .any(|index| args.get(*index).and_then(|arg| resolve_known_function_value(ctx, arg)).is_some());
  if closure_args.iter().all(Option::is_none)
    && nil_argument_types.is_none()
    && trait_argument_types.is_none()
    && method_argument_types.is_none()
    && !known_callback
  {
    let Some(completed) = completed_args.as_deref() else {
      return Ok(false);
    };
    // Omission alone does not require inlining. Preserve the compiled body's
    // ordinary recursive calls and recur loop while passing nominal None.
    let function = *ctx
      .fn_index
      .get(qualified)
      .ok_or_else(|| format!("unknown function: {qualified}"))?;
    emit_direct_fn_call(ctx, function, completed.len() as u32, None, completed, NativeValRepr::F64)?;
    return Ok(true);
  }
  if !arity_ok || definition.params.len() != args.len() {
    return Err(format!(
      "E_WASM_CALL_SPECIALIZATION: `{qualified}` requires a fixed known arity for call-site specialization"
    ));
  }
  if let Some(instance_name) = &definition.recursive_name
    && !known_callback
    && closure_args.iter().all(Option::is_none)
    && let Some(types) = nil_argument_types
      .as_ref()
      .or(trait_argument_types.as_ref())
      .or(method_argument_types.as_ref())
  {
    let use_boxed_dynamic = def_has_open_dynamic_param
      || types
        .iter()
        .any(|value| value.storage.has_boxed_slots() && type_evidence::contains_open_dynamic(&value.annotation));
    if !uses_recur || use_boxed_dynamic {
      let reserve_types = if use_boxed_dynamic {
        types
          .iter()
          .zip(&definition.arg_types)
          .map(|(actual, expected)| canonical_boxed_arg_evidence(expected, actual, definition.open_dynamic_cycle))
          .collect::<Vec<_>>()
      } else {
        types.clone()
      };
      // A boxed open value has one physical ABI. Its operations still require
      // their own proofs, and reserve checks each recursive instance transition.
      if reserve_types.iter().all(|value| {
        is_closed_instance_type(&value.annotation)
          || value
            .literal_fields
            .as_ref()
            .is_some_and(|fields| fields.values().all(is_closed_literal_field))
          || ((value.storage.has_boxed_slots()
            || matches!(
              expand_wasm_value_type(&value.annotation).as_ref(),
              CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn
            ))
            && is_canonical_boxed_type(&value.annotation))
      }) {
        let index = ctx
          .instances
          .borrow_mut()
          .reserve(ctx.enclosing_instance, instance_name, reserve_types.clone())?;
        if use_boxed_dynamic {
          for (arg, target_ev) in args.iter().zip(&reserve_types) {
            emit_storage_value(ctx, arg, NativeValRepr::F64, &target_ev.storage)?;
          }
          ctx.emit(Instruction::Call(index));
        } else {
          emit_direct_fn_call(ctx, index, args.len() as u32, None, args, NativeValRepr::F64)?;
        }
        return Ok(true);
      }
    }
  }
  if ctx.specialization_stack.iter().any(|active| active == qualified) {
    if definition.recursive_name.is_some() && needs_nil_specialization {
      return Err(format!(
        "E_WASM_NIL_TYPE_EVIDENCE: recursive call to `{qualified}` requires closed type arguments; open or growing specialization is unsupported"
      ));
    }
    return Err(format!(
      "E_WASM_CALL_SPECIALIZATION: recursive specialization of `{qualified}` is not supported"
    ));
  }

  let argument_types = nil_argument_types
    .or(trait_argument_types)
    .or(method_argument_types)
    .unwrap_or_else(|| {
      args
        .iter()
        .map(|arg| infer_wasm_value_evidence(ctx, arg))
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default()
    });
  if uses_recur && (closure_args.iter().any(Option::is_some) || argument_types.len() != args.len()) {
    return Err(format!(
      "E_WASM_CALL_SPECIALIZATION: `{qualified}` requires value arguments with proven loop-carried types"
    ));
  }
  let mut bindings = Vec::with_capacity(args.len());
  for (index, (arg, closure_arg)) in args.iter().zip(closure_args).enumerate() {
    if let Some((effects, tail)) = closure_arg {
      for effect in effects {
        emit_expr(ctx, effect)?;
        ctx.emit(Instruction::Drop);
      }
      let closure = resolve_inline_closure(ctx, tail).expect("validated inline closure");
      let param_name = &definition.params[index];
      let needs_materialization =
        closure::closure_name_may_escape(param_name, &definition.body) || closure::inline_closure_requires_materialization(&closure);
      if needs_materialization {
        let override_arg_types = argument_types
          .get(index)
          .and_then(|ev| ev.annotation.resolve_to_fn())
          .map(|sig| sig.arg_types.clone());
        let local = closure::emit_materialize_inline_closure_with_arg_types(ctx, &closure, Some(tail), override_arg_types.as_deref())?;
        let mut materialized = (*closure).clone();
        materialized.materialized_local = Some(local);
        bindings.push(InlineArgument::Closure(Arc::new(materialized), Some(local)));
      } else {
        bindings.push(InlineArgument::Closure(closure, None));
      }
    } else {
      let function_value = (!uses_recur).then(|| resolve_known_function_value(ctx, arg)).flatten();
      let number_literal = (!uses_recur).then(|| resolve_known_number_literal(ctx, arg)).flatten();
      let unboxed_scalar = !uses_recur && expr_is_guaranteed_unboxed_scalar(ctx, arg);
      emit_expr(ctx, arg)?;
      let local = ctx.alloc_local();
      ctx.emit(Instruction::LocalSet(local));
      // Non-recursive specialization gives this immutable parameter a fresh
      // slot, just like an inline closure argument. A recur slot may change.
      if let Some(definition) = function_value {
        ctx.local_function_values.insert(local, definition);
      }
      if let Some(n) = number_literal {
        ctx.local_number_literals.insert(local, n);
      }
      if unboxed_scalar {
        ctx.unboxed_scalar_locals.insert(local);
      }
      bindings.push(InlineArgument::Value(local));
    }
  }

  let caller_locals = std::mem::take(&mut ctx.locals);
  let caller_local_types = std::mem::take(&mut ctx.local_types);
  let caller_closures = std::mem::take(&mut ctx.lambda_locals);
  let mut parameter_locals = Vec::with_capacity(definition.params.len());
  for (index, (param, binding)) in definition.params.iter().zip(bindings).enumerate() {
    match binding {
      InlineArgument::Value(local) => {
        parameter_locals.push(local);
        ctx.locals.insert(param.clone(), local);
        if let Some(annotation) = argument_types.get(index) {
          ctx.local_types.insert(param.clone(), annotation.clone());
        }
      }
      InlineArgument::Closure(closure, materialized) => {
        let self_recursive = closure::inline_closure_requires_materialization(&closure);
        if !self_recursive {
          ctx.lambda_locals.insert(param.clone(), closure);
        }
        if let Some(local) = materialized {
          ctx.locals.insert(param.clone(), local);
          if let Some(annotation) = argument_types.get(index) {
            ctx.local_types.insert(param.clone(), annotation.clone());
          }
        }
      }
    }
  }
  ctx.specialization_stack.push(qualified.to_owned());
  let result = if uses_recur {
    reject_non_tail_recur(&definition.body, qualified).and_then(|()| {
      emit_selected_recur_loop(
        ctx,
        &definition.params,
        parameter_locals,
        argument_types,
        &definition.body,
        &definition.arg_types,
      )
    })
  } else {
    emit_body(ctx, &definition.body)
  };
  ctx.specialization_stack.pop();
  ctx.locals = caller_locals;
  ctx.local_types = caller_local_types;
  ctx.lambda_locals = caller_closures;
  result.map_err(|error| format!("{error} (specializing `{qualified}`)"))?;
  Ok(true)
}

#[cfg(test)]
mod instance_tests {
  use super::*;

  #[test]
  fn recursive_ref_arguments_require_a_closed_payload() {
    use CalcitTypeAnnotation as T;
    assert!(is_closed_instance_type(&T::Ref(Arc::new(T::Number))));
    assert!(!is_closed_instance_type(&T::Ref(Arc::new(T::Dynamic))));
    assert!(!is_closed_instance_type(&T::Ref(Arc::new(T::List(Arc::new(T::Dynamic))))));
  }

  #[test]
  fn recursive_slots_close_cycles_and_bound_new_signatures() {
    let mut instances = Instances::default();
    let number = WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number));
    let list = WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::List(number.annotation.clone())));
    let walk = instances.reserve(None, "app/walk", vec![number.clone()]).unwrap();
    let step = instances.reserve(Some(walk), "app/step", vec![number.clone()]).unwrap();
    assert_eq!(instances.reserve(Some(step), "app/walk", vec![number]).unwrap(), walk);
    assert!(
      instances
        .reserve(Some(step), "app/walk", vec![list.clone()])
        .unwrap_err()
        .contains("changes its type arguments")
    );
    assert_ne!(instances.reserve(None, "app/walk", vec![list.clone()]).unwrap(), walk);
    let outer = instances.reserve(None, "app/descend", vec![list]).unwrap();
    let inner = instances
      .reserve(
        Some(outer),
        "app/descend",
        vec![WasmTypeEvidence::contract(Arc::new(CalcitTypeAnnotation::Number))],
      )
      .unwrap();
    assert_ne!(outer, inner);
    assert_eq!(instances.entries.len(), 5);
  }
}
