use super::*;

pub(super) fn static_predicate_condition_outcome(ctx: &WasmGenCtx, condition: &Calcit, allow_bool_leaf: bool) -> Option<bool> {
  static_predicate_condition_outcome_in_scope(
    ctx,
    condition,
    allow_bool_leaf,
    &ctx.local_types,
    &ctx.lambda_locals,
    &PredicateScope::default(),
    &mut HashSet::new(),
  )
}

#[derive(Clone, Default)]
pub(super) struct PredicateScope {
  bools: HashMap<String, bool>,
  tags: HashMap<String, String>,
  inside_helper: bool,
}

impl PredicateScope {
  fn known_tag(
    &self,
    ctx: &WasmGenCtx,
    expr: &Calcit,
    locals: &HashMap<String, WasmTypeEvidence>,
    closures: &HashMap<String, Arc<InlineClosure>>,
    visiting: &mut HashSet<String>,
  ) -> Option<String> {
    match expr {
      Calcit::Tag(tag) => Some(tag.ref_str().to_owned()),
      Calcit::Local(local) => self.tags.get(local.sym.as_ref()).cloned(),
      Calcit::List(items) if items.len() == 2 && matches!(items.first(), Some(Calcit::Proc(CalcitProc::TypeOf))) => {
        let value = infer_wasm_evidence_in_scope(ctx, &items[1], locals, closures, visiting)?;
        proven_disjoint_value_kind(&expand_wasm_value_type(&value.annotation)).map(str::to_owned)
      }
      _ => None,
    }
  }
}

pub(super) fn static_predicate_condition_outcome_in_scope(
  ctx: &WasmGenCtx,
  condition: &Calcit,
  allow_bool_leaf: bool,
  local_types: &HashMap<String, WasmTypeEvidence>,
  closures: &HashMap<String, Arc<InlineClosure>>,
  scope: &PredicateScope,
  visiting: &mut HashSet<String>,
) -> Option<bool> {
  if allow_bool_leaf {
    match condition {
      Calcit::Bool(b) => return Some(*b),
      Calcit::Local(local) => return scope.bools.get(local.sym.as_ref()).copied(),
      Calcit::Symbol { sym, .. } => return scope.bools.get(sym.as_ref()).copied(),
      _ => {}
    }
  }
  let Calcit::List(items) = condition else {
    return None;
  };
  let head = items.first()?;
  if matches!(head, Calcit::Syntax(CalcitSyntax::CoreLet, _))
    && items.len() == 3
    && let Some(Calcit::List(pair)) = items.get(1)
  {
    if pair.is_empty() {
      return static_predicate_condition_outcome_in_scope(ctx, &items[2], allow_bool_leaf, local_types, closures, scope, visiting);
    }
    if pair.len() == 2 {
      let bound_sym = match &pair[0] {
        Calcit::Local(local) => local.sym.as_ref(),
        Calcit::Symbol { sym, .. } => sym.as_ref(),
        _ => return None,
      };
      let rhs_evidence = infer_wasm_evidence_in_scope(ctx, &pair[1], local_types, closures, visiting)
        .unwrap_or_else(|| WasmTypeEvidence::contract(DYNAMIC_TYPE.clone()));
      let rhs_bool = static_predicate_condition_outcome_in_scope(ctx, &pair[1], true, local_types, closures, scope, visiting);
      let mut body_types = local_types.clone();
      body_types.insert(bound_sym.to_owned(), rhs_evidence);
      let mut body_closures = closures.clone();
      if let Some(closure) = resolve_inline_closure_in_scope(ctx, &pair[1], local_types, closures) {
        body_closures.insert(bound_sym.to_owned(), closure);
      } else {
        body_closures.remove(bound_sym);
      }
      let mut body_scope = scope.clone();
      body_scope.bools.remove(bound_sym);
      body_scope.tags.remove(bound_sym);
      if let Some(value) = rhs_bool {
        body_scope.bools.insert(bound_sym.to_owned(), value);
      } else if let Some(tag) = scope.known_tag(ctx, &pair[1], local_types, closures, visiting) {
        body_scope.tags.insert(bound_sym.to_owned(), tag);
      }
      return static_predicate_condition_outcome_in_scope(
        ctx,
        &items[2],
        allow_bool_leaf,
        &body_types,
        &body_closures,
        &body_scope,
        visiting,
      );
    }
    return None;
  }
  if matches!(head, Calcit::Syntax(CalcitSyntax::If, _)) && (3..=4).contains(&items.len()) {
    let cond_val = static_predicate_condition_outcome_in_scope(ctx, items.get(1)?, true, local_types, closures, scope, visiting)?;
    return if cond_val {
      static_predicate_condition_outcome_in_scope(ctx, items.get(2)?, true, local_types, closures, scope, visiting)
    } else if let Some(alt) = items.get(3) {
      static_predicate_condition_outcome_in_scope(ctx, alt, true, local_types, closures, scope, visiting)
    } else {
      Some(false)
    };
  }
  // Inspect a fixed predicate helper at its call site. Leave nested calls and
  // back edges unknown; its condition is still emitted to preserve effects.
  if !scope.inside_helper
    && !matches!(head, Calcit::Symbol { sym, .. } if local_types.contains_key(sym.as_ref()) || closures.contains_key(sym.as_ref()) || ctx.locals.contains_key(sym.as_ref()))
    && let Some(key) = direct_definition_reference(head)
    && let Some((ns, name)) = key.rsplit_once('/')
    && ns != calcit_core::calcit::CORE_NS
    && let Some(def) = ctx.static_fn_defs.get(&key)
    && let Some(signature) = program::lookup_def_schema(ns, name).resolve_to_fn()
    && matches!(signature.return_type.as_ref(), CalcitTypeAnnotation::Bool)
    && def.fixed_arity
    && def.params.len() + 1 == items.len()
    && items.iter().skip(1).all(|arg| !matches!(arg, Calcit::List(_)))
    && !def.body.iter().any(check_uses_recur)
  {
    let mut actuals = HashMap::new();
    for (name, arg) in def.params.iter().zip(items.iter().skip(1)) {
      actuals.insert(
        name.clone(),
        infer_wasm_evidence_in_scope(ctx, arg, local_types, closures, visiting)?,
      );
    }
    let tail = def
      .body
      .iter()
      .rfind(|expr| !calcit_core::builtins::syntax::is_function_metadata_hint(expr))?;
    let helper_scope = PredicateScope {
      inside_helper: true,
      ..Default::default()
    };
    return static_predicate_condition_outcome_in_scope(ctx, tail, true, &actuals, &HashMap::new(), &helper_scope, visiting);
  }
  if items.len() == 3 {
    let eq_kind = match head {
      Calcit::Proc(CalcitProc::NativeEquals) => Some(true),
      Calcit::Import(import) if import.ns.as_ref() == calcit_core::calcit::CORE_NS => match import.def.as_ref() {
        "=" | "&=" => Some(true),
        "not=" => Some(false),
        _ => None,
      },
      Calcit::Symbol { sym, info, .. }
        if info.at_ns.as_ref() == calcit_core::calcit::CORE_NS
          && !local_types.contains_key(sym.as_ref())
          && !ctx.locals.contains_key(sym.as_ref())
          && !closures.contains_key(sym.as_ref()) =>
      {
        match sym.as_ref() {
          "=" | "&=" => Some(true),
          "not=" => Some(false),
          _ => None,
        }
      }
      _ => None,
    }?;
    if let (Some(left), Some(right)) = (
      scope.known_tag(ctx, &items[1], local_types, closures, visiting),
      scope.known_tag(ctx, &items[2], local_types, closures, visiting),
    ) {
      return Some((left == right) == eq_kind);
    }
    let left_ev = infer_wasm_evidence_in_scope(ctx, items.get(1)?, local_types, closures, visiting)?;
    let right_ev = infer_wasm_evidence_in_scope(ctx, items.get(2)?, local_types, closures, visiting)?;
    let left_ty = expand_wasm_value_type(left_ev.scalar_origin.as_ref().unwrap_or(&left_ev.annotation));
    let right_ty = expand_wasm_value_type(right_ev.scalar_origin.as_ref().unwrap_or(&right_ev.annotation));
    let left_kind = proven_disjoint_value_kind(&left_ty)?;
    let right_kind = proven_disjoint_value_kind(&right_ty)?;
    if left_kind != right_kind {
      return Some(!eq_kind);
    }
    if matches!(left_kind, "nil" | "unit") {
      return Some(eq_kind);
    }
    return None;
  }
  if items.len() != 2 {
    return None;
  }
  let proc = match head {
    Calcit::Proc(p) => Some(*p),
    Calcit::Import(import) if import.ns.as_ref() == calcit_core::calcit::CORE_NS => CalcitProc::parse_source_proc(&import.def),
    Calcit::Symbol { sym, info, .. }
      if info.at_ns.as_ref() == calcit_core::calcit::CORE_NS
        && !local_types.contains_key(sym.as_ref())
        && !ctx.locals.contains_key(sym.as_ref())
        && !closures.contains_key(sym.as_ref()) =>
    {
      CalcitProc::parse_source_proc(sym)
    }
    _ => None,
  }?;
  if proc == CalcitProc::Not {
    return static_predicate_condition_outcome_in_scope(ctx, items.get(1)?, true, local_types, closures, scope, visiting).map(|b| !b);
  }
  let operand = items.get(1)?;
  if matches!(proc, CalcitProc::FnQuestion)
    && (resolve_inline_closure_in_scope(ctx, operand, local_types, closures).is_some()
      || (!scope.inside_helper && resolve_known_function_value(ctx, operand).is_some()))
  {
    return Some(true);
  }
  let ty =
    infer_wasm_evidence_in_scope(ctx, operand, local_types, closures, visiting).map(|ev| expand_wasm_value_type(&ev.annotation))?;
  if nil_type_evidence_is_open(&ty)
    || matches!(ty.as_ref(), CalcitTypeAnnotation::Nullable(_, _) | CalcitTypeAnnotation::Custom(_))
    || ty.resolve_to_union().is_some()
  {
    return None;
  }
  match proc {
    CalcitProc::TagQuestion => Some(matches!(ty.as_ref(), CalcitTypeAnnotation::Tag)),
    CalcitProc::NilQuestion => Some(matches!(ty.as_ref(), CalcitTypeAnnotation::Nil)),
    CalcitProc::ListQuestion => Some(matches!(
      ty.as_ref(),
      CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_)
    )),
    CalcitProc::MapQuestion => Some(matches!(ty.as_ref(), CalcitTypeAnnotation::Map(_, _))),
    CalcitProc::SetQuestion => Some(matches!(ty.as_ref(), CalcitTypeAnnotation::Set(_))),
    CalcitProc::StringQuestion => Some(matches!(ty.as_ref(), CalcitTypeAnnotation::String)),
    CalcitProc::NumberQuestion => Some(matches!(
      ty.as_ref(),
      CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)
    )),
    CalcitProc::BoolQuestion => Some(matches!(ty.as_ref(), CalcitTypeAnnotation::Bool)),
    CalcitProc::SymbolQuestion => Some(matches!(ty.as_ref(), CalcitTypeAnnotation::Symbol)),
    CalcitProc::FnQuestion => {
      Some(matches!(ty.as_ref(), CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn) || ty.resolve_to_fn().is_some())
    }
    CalcitProc::StructQuestion => Some(
      matches!(
        ty.as_ref(),
        CalcitTypeAnnotation::Struct(_, _) | CalcitTypeAnnotation::StructValue(_)
      ) || ty.resolve_to_struct().is_some(),
    ),
    CalcitProc::EnumQuestion => Some(
      matches!(
        ty.as_ref(),
        CalcitTypeAnnotation::Enum(_, _) | CalcitTypeAnnotation::EnumValue(_) | CalcitTypeAnnotation::AnonymousEnum
      ) || ty.resolve_to_enum().is_some(),
    ),
    _ => None,
  }
}

fn resolve_control_flow_proc(ctx: &WasmGenCtx, head: &Calcit) -> Option<CalcitProc> {
  match head {
    Calcit::Proc(p) => Some(*p),
    Calcit::Import(import) if import.ns.as_ref() == calcit_core::calcit::CORE_NS => CalcitProc::parse_source_proc(&import.def),
    Calcit::Symbol { sym, info, .. }
      if info.at_ns.as_ref() == calcit_core::calcit::CORE_NS && !ctx.local_types.contains_key(sym.as_ref()) =>
    {
      CalcitProc::parse_source_proc(sym)
    }
    _ => None,
  }
}

fn narrowed_evidence_for_predicate(proc: CalcitProc) -> Option<(Arc<CalcitTypeAnnotation>, OpenStorage)> {
  let ev = match proc {
    CalcitProc::MapQuestion => (
      Arc::new(CalcitTypeAnnotation::Map(DYNAMIC_TYPE.clone(), DYNAMIC_TYPE.clone())),
      OpenStorage::Boxed,
    ),
    CalcitProc::ListQuestion => (Arc::new(CalcitTypeAnnotation::List(DYNAMIC_TYPE.clone())), OpenStorage::Boxed),
    CalcitProc::SetQuestion => (Arc::new(CalcitTypeAnnotation::Set(DYNAMIC_TYPE.clone())), OpenStorage::Boxed),
    CalcitProc::EnumQuestion => (Arc::new(CalcitTypeAnnotation::AnonymousEnum), OpenStorage::Boxed),
    CalcitProc::NumberQuestion => (Arc::new(CalcitTypeAnnotation::Number), OpenStorage::Boxed),
    CalcitProc::TagQuestion => (Arc::new(CalcitTypeAnnotation::Tag), OpenStorage::Boxed),
    CalcitProc::BoolQuestion => (Arc::new(CalcitTypeAnnotation::Bool), OpenStorage::Boxed),
    CalcitProc::NilQuestion => (Arc::new(CalcitTypeAnnotation::Nil), OpenStorage::Boxed),
    CalcitProc::StringQuestion => (Arc::new(CalcitTypeAnnotation::String), OpenStorage::Unspecified),
    CalcitProc::SymbolQuestion => (Arc::new(CalcitTypeAnnotation::Symbol), OpenStorage::Unspecified),
    _ => return None,
  };
  Some(ev)
}

fn collect_then_narrowings<'a>(ctx: &WasmGenCtx, cond: &'a Calcit, out: &mut Vec<(&'a str, WasmTypeEvidence)>) {
  let Calcit::List(items) = cond else {
    return;
  };
  let Some(head) = items.first() else {
    return;
  };
  if matches!(head, Calcit::Syntax(CalcitSyntax::If, _)) && items.len() == 4 && matches!(items[3], Calcit::Bool(false) | Calcit::Nil) {
    collect_then_narrowings(ctx, &items[1], out);
    collect_then_narrowings(ctx, &items[2], out);
    return;
  }
  if items.len() != 2 {
    return;
  }
  let Some(proc) = resolve_control_flow_proc(ctx, head) else {
    return;
  };
  let Some((narrow_ty, narrow_storage)) = narrowed_evidence_for_predicate(proc) else {
    return;
  };
  let name = match &items[1] {
    Calcit::Local(local) => local.sym.as_ref(),
    Calcit::Symbol { sym, .. } => sym.as_ref(),
    _ => return,
  };
  let Some(current) = ctx.local_types.get(name) else {
    return;
  };
  if current.storage == OpenStorage::Boxed
    && matches!(expand_wasm_value_type(&current.annotation).as_ref(), CalcitTypeAnnotation::Dynamic)
  {
    out.push((
      name,
      WasmTypeEvidence {
        storage: narrow_storage,
        ..WasmTypeEvidence::contract(narrow_ty)
      },
    ));
  }
}

fn collect_else_narrowings<'a>(ctx: &WasmGenCtx, cond: &'a Calcit, out: &mut Vec<(&'a str, WasmTypeEvidence)>) {
  let Calcit::List(items) = cond else {
    return;
  };
  if items.len() == 2 && resolve_control_flow_proc(ctx, &items[0]) == Some(CalcitProc::Not) {
    collect_then_narrowings(ctx, &items[1], out);
  }
}

fn with_narrowed_locals<T>(
  ctx: &mut WasmGenCtx,
  narrowings: &[(&str, WasmTypeEvidence)],
  f: impl FnOnce(&mut WasmGenCtx) -> Result<T, String>,
) -> Result<T, String> {
  let mut saved = Vec::with_capacity(narrowings.len());
  for (name, evidence) in narrowings {
    let prev = ctx.local_types.insert((*name).to_owned(), evidence.clone());
    saved.push(((*name).to_owned(), prev));
  }
  let res = f(ctx);
  for (name, prev) in saved.into_iter().rev() {
    match prev {
      Some(ev) => {
        ctx.local_types.insert(name, ev);
      }
      None => {
        ctx.local_types.remove(&name);
      }
    }
  }
  res
}

/// Emit WASM for `if` expression returning `F64`.
pub(super) fn emit_if(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  emit_if_as_repr(ctx, args, NativeValRepr::F64)
}

/// Emit WASM for `if` expression returning `dst_repr`.
pub(super) fn emit_if_as_repr(ctx: &mut WasmGenCtx, args: &[Calcit], dst_repr: NativeValRepr) -> Result<(), String> {
  if args.len() < 2 || args.len() > 3 {
    return Err(format!("if expects 2-3 args, got {}", args.len()));
  }
  if let Some(taken) = static_predicate_condition_outcome(ctx, &args[0], false) {
    emit_if_condition(ctx, &args[0])?;
    ctx.emit(Instruction::Drop);
    if taken {
      return emit_expr_as_repr(ctx, &args[1], dst_repr);
    } else if args.len() == 3 {
      return emit_expr_as_repr(ctx, &args[2], dst_repr);
    } else {
      emit_unit_const_repr(ctx, dst_repr);
      return Ok(());
    }
  }
  let mut then_narrowings = Vec::new();
  collect_then_narrowings(ctx, &args[0], &mut then_narrowings);
  let mut else_narrowings = Vec::new();
  collect_else_narrowings(ctx, &args[0], &mut else_narrowings);
  let then_ev = with_narrowed_locals(ctx, &then_narrowings, |ctx| Ok(infer_wasm_evidence(ctx, &args[1])))?;
  let otherwise = args.get(2).unwrap_or(&Calcit::Unit);
  let else_ev = with_narrowed_locals(ctx, &else_narrowings, |ctx| Ok(infer_wasm_evidence(ctx, otherwise)))?;
  let storage = if matches!(then_ev.annotation.as_ref(), CalcitTypeAnnotation::Never)
    || matches!(else_ev.annotation.as_ref(), CalcitTypeAnnotation::Never)
  {
    OpenStorage::Unspecified
  } else {
    then_ev
      .storage
      .join(&else_ev.storage)
      .ok_or("E_WASM_NIL_TYPE_EVIDENCE: branch list storage differs")?
  };
  emit_if_condition(ctx, &args[0])?;
  let after_cond_resets = ctx.reset_initialized_atoms.clone();
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(dst_repr.val_type())));
  ctx.block_depth += 1;
  with_narrowed_locals(ctx, &then_narrowings, |ctx| emit_storage_value(ctx, &args[1], dst_repr, &storage))?;
  let then_resets = std::mem::replace(&mut ctx.reset_initialized_atoms, after_cond_resets);
  ctx.emit(Instruction::Else);
  with_narrowed_locals(ctx, &else_narrowings, |ctx| emit_storage_value(ctx, otherwise, dst_repr, &storage))?;
  ctx.reset_initialized_atoms.retain(|k| then_resets.contains(k));
  ctx.block_depth -= 1;
  ctx.emit(Instruction::End);
  Ok(())
}

/// Leave an `if` condition's truthiness on the stack as i32.
pub(super) fn emit_if_condition(ctx: &mut WasmGenCtx, condition: &Calcit) -> Result<(), String> {
  let annotation = infer_wasm_static_type(ctx, condition)
    .ok_or_else(|| "E_NON_BOOL_CONDITION: if requires a proven Bool condition type in WASM".to_owned())?;
  let expanded = expand_wasm_value_type(&annotation);
  match expanded.as_ref() {
    CalcitTypeAnnotation::Never => {
      emit_expr(ctx, condition)?;
      ctx.emit(Instruction::Drop);
      ctx.emit(Instruction::I32Const(0));
      Ok(())
    }
    CalcitTypeAnnotation::Bool => emit_expr_as_repr(ctx, condition, NativeValRepr::BoolI32),
    other => Err(format!(
      "E_NON_BOOL_CONDITION: if condition expects Bool in WASM, got `{}`",
      other.to_brief_string()
    )),
  }
}

/// A local argument whose attached impls are chosen at runtime.
pub(super) fn selected_local<'a>(ctx: &WasmGenCtx, arg: &'a Calcit) -> Option<(&'a str, u32)> {
  let name = match arg {
    Calcit::Local(local) => local.sym.as_ref(),
    Calcit::Symbol { sym, .. } => sym.as_ref(),
    _ => return None,
  };
  let index = *ctx.locals.get(name)?;
  ctx.impl_selectors.contains_key(&index).then_some((name, index))
}

/// Evidence that construction or transport fixed a nominal value's impls.
pub(super) fn exact_nominal_evidence(ctx: &WasmGenCtx, expr: &Calcit) -> Option<WasmTypeEvidence> {
  infer_wasm_value_evidence(ctx, expr).filter(|evidence| evidence.exact_impls && is_nominal_value_annotation(&evidence.annotation))
}

fn indexed_tuple_slots(ctx: &WasmGenCtx, items: &calcit_core::calcit::CalcitList) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if items.len() != 3
    || !matches!(items.first(), Some(Calcit::Proc(CalcitProc::NativeListNth)))
    || matches!(items[2], Calcit::Number(_))
  {
    return None;
  }
  let ty = infer_wasm_static_type(ctx, &items[1])?;
  let slots = extract_fixed_list_slot_types(ctx, &items[1], &ty)?;
  (slots.len() <= MAX_IMPL_ALTERNATIVES && slots.iter().all(|s| proven_disjoint_value_kind(s).is_some())).then_some(slots)
}

/// The finite actual impl identities of a value whose `if` branches disagree.
/// A data-shape join would discard them; `None` keeps ordinary lowering.
pub(super) fn impl_alternatives(ctx: &WasmGenCtx, expr: &Calcit) -> Option<Vec<WasmTypeEvidence>> {
  if let Some((_, index)) = selected_local(ctx, expr) {
    return Some(ctx.impl_selectors[&index].alternatives.clone());
  }
  let Calcit::List(items) = expr else {
    return None;
  };
  if let Some(slots) = indexed_tuple_slots(ctx, items) {
    let mut alternatives = Vec::new();
    for slot in slots {
      let ev = WasmTypeEvidence::contract(slot);
      if !alternatives.contains(&ev) {
        alternatives.push(ev);
      }
    }
    return (alternatives.len() > 1).then_some(alternatives);
  }
  if items.len() != 4 || !matches!(items.first(), Some(Calcit::Syntax(CalcitSyntax::If, _))) {
    return None;
  }
  let mut alternatives: Vec<WasmTypeEvidence> = vec![];
  for branch in [&items[2], &items[3]] {
    if expression_definitely_diverges(branch) {
      continue;
    }
    let identities = impl_alternatives(ctx, branch).or_else(|| exact_nominal_evidence(ctx, branch).map(|evidence| vec![evidence]))?;
    for identity in identities {
      if !alternatives.contains(&identity) {
        alternatives.push(identity);
      }
    }
  }
  if alternatives.len() > 1
    && let Some(first_ref) = alternatives.first().and_then(|first| nominal_type_def_ref(&first.annotation))
    && alternatives
      .iter()
      .all(|alt| nominal_type_def_ref(&alt.annotation).as_deref() == Some(first_ref.as_str()))
  {
    return None;
  }
  (alternatives.len() > 1 && alternatives.len() <= MAX_IMPL_ALTERNATIVES).then_some(alternatives)
}

/// Emit a value from `impl_alternatives`, recording its identity in `selector`.
pub(super) fn emit_selecting_value(ctx: &mut WasmGenCtx, expr: &Calcit, selector: &ImplSelector) -> Result<(), String> {
  if let Some((_, index)) = selected_local(ctx, expr) {
    let source = ctx.impl_selectors[&index].clone();
    ctx.emit(Instruction::LocalGet(index));
    for (from, identity) in source.alternatives.iter().enumerate() {
      let to = selector
        .index_of(identity)
        .ok_or("E_WASM_TRAIT_TYPE_EVIDENCE: selected implementation is missing from its join")?;
      ctx.emit(Instruction::LocalGet(source.local));
      ctx.emit(Instruction::I32Const(from as i32));
      ctx.emit(Instruction::I32Eq);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
      ctx.emit(Instruction::I32Const(to as i32));
      ctx.emit(Instruction::LocalSet(selector.local));
      ctx.emit(Instruction::End);
    }
    return Ok(());
  }
  let Calcit::List(items) = expr else {
    return Err("E_WASM_TRAIT_TYPE_EVIDENCE: selected implementation requires a branch join".into());
  };
  if let Some(slots) = indexed_tuple_slots(ctx, items) {
    return lists::emit_list_nth_selected(ctx, &items.drop_left().to_vec(), Some((selector, &slots)));
  }
  emit_if_condition(ctx, &items[1])?;
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.block_depth += 1;
  let result = emit_selecting_branch(ctx, &items[2], selector).and_then(|()| {
    ctx.emit(Instruction::Else);
    emit_selecting_branch(ctx, &items[3], selector)
  });
  ctx.block_depth -= 1;
  result?;
  ctx.emit(Instruction::End);
  Ok(())
}

pub(super) fn emit_selecting_branch(ctx: &mut WasmGenCtx, branch: &Calcit, selector: &ImplSelector) -> Result<(), String> {
  if expression_definitely_diverges(branch) {
    return emit_expr(ctx, branch);
  }
  if impl_alternatives(ctx, branch).is_some() {
    return emit_selecting_value(ctx, branch, selector);
  }
  let position = exact_nominal_evidence(ctx, branch)
    .and_then(|evidence| selector.index_of(&evidence))
    .ok_or("E_WASM_TRAIT_TYPE_EVIDENCE: branch implementation identity changed while lowering its join")?;
  emit_expr(ctx, branch)?;
  ctx.emit(Instruction::I32Const(position as i32));
  ctx.emit(Instruction::LocalSet(selector.local));
  Ok(())
}

/// Lower a call reading a selected local once per actual identity, so method
/// selection and call-site specialization see exact evidence in each branch.
/// Only the matching branch runs, keeping evaluation order and effects.
pub(super) fn emit_call_per_selected_impl(
  ctx: &mut WasmGenCtx,
  xs: &calcit_core::calcit::CalcitList,
  name: &str,
  index: u32,
) -> Result<(), String> {
  let selector = ctx.impl_selectors.remove(&index).expect("selected local has a selector");
  let old_type = ctx.local_types.get(name).cloned();
  let old_depth = ctx.block_depth;
  let last = selector.alternatives.len() - 1;
  let result = (|| {
    for (position, identity) in selector.alternatives.iter().enumerate() {
      if position < last {
        ctx.emit(Instruction::LocalGet(selector.local));
        ctx.emit(Instruction::I32Const(position as i32));
        ctx.emit(Instruction::I32Eq);
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
        ctx.block_depth += 1;
      }
      ctx.local_types.insert(name.to_owned(), identity.clone());
      emit_call_expr(ctx, xs)?;
      if position < last {
        ctx.emit(Instruction::Else);
      }
    }
    for _ in 0..last {
      ctx.emit(Instruction::End);
    }
    Ok(())
  })();
  ctx.block_depth = old_depth;
  match old_type {
    Some(evidence) => ctx.local_types.insert(name.to_owned(), evidence),
    None => ctx.local_types.remove(name),
  };
  ctx.impl_selectors.insert(index, selector);
  result
}

/// Bind call arguments up to a branch join in order, so the join becomes a
/// selected local without moving any argument's evaluation. Imported values
/// can inline effectful initializers and must be bound too. Other atoms stay
/// in place because some heads read constructor/trait metadata syntactically.
pub(super) fn emit_call_binding_impl_join(
  ctx: &mut WasmGenCtx,
  xs: &calcit_core::calcit::CalcitList,
  join: usize,
) -> Result<(), String> {
  let ns: Arc<str> = Arc::from(ctx.source_ns.as_str());
  let mut call = vec![xs[0].clone()];
  let mut pairs = vec![];
  for (position, arg) in xs.drop_left().iter().enumerate() {
    let metadata = position == 0
      && matches!(
        xs[0],
        Calcit::Proc(CalcitProc::NativeStruct | CalcitProc::NativeNamedEnumNew | CalcitProc::NativeTraitCall)
      );
    let runtime_value = !metadata
      && matches!(arg, Calcit::Import(import) if {
        let qualified = format!("{}/{}", import.ns, import.def);
        ctx.value_imports.contains_key(&qualified) && !ctx.atom_globals.contains_key(&qualified)
      });
    if position > join || (position < join && !matches!(arg, Calcit::List(_)) && !runtime_value) {
      call.push(arg.clone());
      continue;
    }
    let name = Calcit::Local(CalcitLocal {
      idx: 0,
      sym: Arc::from(format!("&impl-join-arg:{}:{position}", ctx.next_local)),
      info: Arc::new(calcit_core::calcit::CalcitSymbolInfo {
        at_ns: ns.clone(),
        at_def: Arc::from(""),
      }),
      location: None,
      type_info: DYNAMIC_TYPE.clone(),
    });
    pairs.push(Calcit::from(vec![name.clone(), arg.clone()]));
    call.push(name);
  }
  emit_let_pairs(ctx, &pairs, &[Calcit::from(call)])
}

/// Write the impl identities a back edge carries into its loop selectors.
pub(super) fn emit_recur_selections(ctx: &mut WasmGenCtx, selections: &[Option<(u32, usize)>]) {
  for (local, position) in selections.iter().flatten() {
    ctx.emit(Instruction::I32Const(*position as i32));
    ctx.emit(Instruction::LocalSet(*local));
  }
}

/// Handle `calcit.core/let` in call position: `(let ((name val)...) body...)`.
/// First arg is a list of binding pairs; remaining args are the body expressions.
pub(super) fn emit_let_multi(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.is_empty() {
    ctx.emit(f64_const(0.0));
    return Ok(());
  }
  let Calcit::List(pairs_list) = &args[0] else {
    return Err(format!("let expects a list of binding pairs, got: {}", args[0]));
  };
  let body = &args[1..];
  emit_let_pairs(ctx, &pairs_list.to_vec(), body)
}

/// Keep let value, type and closure lookup metadata inside its lexical body.
pub(super) fn emit_scoped_let(
  ctx: &mut WasmGenCtx,
  name: &str,
  value: &Calcit,
  may_escape: bool,
  body: impl FnOnce(&mut WasmGenCtx) -> Result<(), String>,
) -> Result<(), String> {
  let old_local = ctx.locals.get(name).copied();
  let old_type = ctx.local_types.get(name).cloned();
  let old_closure = ctx.lambda_locals.get(name).cloned();
  let result = (|| {
    let binding_type = infer_wasm_value_evidence(ctx, value);
    let function_value = resolve_known_function_value(ctx, value);
    let number_literal = resolve_known_number_literal(ctx, value);
    // Resolve/evaluate the RHS against the outer scope before binding its name.
    if let Some(closure) = resolve_inline_closure(ctx, value) {
      let self_recursive = closure::inline_closure_requires_materialization(&closure);
      if may_escape || self_recursive {
        let local = closure::emit_materialize_inline_closure(ctx, &closure, Some(value))?;
        if self_recursive {
          ctx.lambda_locals.remove(name);
        } else {
          let mut materialized = (*closure).clone();
          materialized.materialized_local = Some(local);
          ctx.lambda_locals.insert(name.to_owned(), Arc::new(materialized));
        }
        ctx.locals.insert(name.to_owned(), local);
      } else {
        ctx.lambda_locals.insert(name.to_owned(), closure);
        ctx.locals.remove(name);
      }
    } else if let Some(alternatives) = impl_alternatives(ctx, value) {
      let selector = ImplSelector {
        local: ctx.alloc_local_typed(ValType::I32),
        alternatives,
      };
      emit_selecting_value(ctx, value, &selector)?;
      ctx.lambda_locals.remove(name);
      let index = ctx.declare_local(name);
      ctx.emit(Instruction::LocalSet(index));
      ctx.impl_selectors.insert(index, selector);
    } else {
      let repr = binding_type
        .as_ref()
        .filter(|ev| ev.storage != OpenStorage::Boxed)
        .map_or(NativeValRepr::F64, |ev| NativeValRepr::from_type_annotation(&ev.annotation));
      emit_expr_as_repr(ctx, value, repr)?;
      ctx.lambda_locals.remove(name);
      let index = ctx.declare_local_with_repr(name, repr);
      ctx.emit(Instruction::LocalSet(index));
      if let Some(definition) = function_value {
        ctx.local_function_values.insert(index, definition);
      }
      if let Some(n) = number_literal {
        ctx.local_number_literals.insert(index, n);
      }
    }
    if let Some(annotation) = binding_type {
      ctx.local_types.insert(name.to_owned(), annotation);
    } else {
      ctx.local_types.remove(name);
    }
    body(ctx)
  })();
  // Restore lookup metadata even on failure; emitted local slots stay allocated.
  match old_local {
    Some(index) => {
      ctx.locals.insert(name.to_owned(), index);
    }
    None => {
      ctx.locals.remove(name);
    }
  }
  match old_type {
    Some(annotation) => {
      ctx.local_types.insert(name.to_owned(), annotation);
    }
    None => {
      ctx.local_types.remove(name);
    }
  }
  match old_closure {
    Some(closure) => {
      ctx.lambda_locals.insert(name.to_owned(), closure);
    }
    None => {
      ctx.lambda_locals.remove(name);
    }
  }
  result
}

pub(super) fn emit_let_pairs(ctx: &mut WasmGenCtx, pairs: &[Calcit], body: &[Calcit]) -> Result<(), String> {
  if pairs.is_empty() {
    return emit_body(ctx, body);
  }
  let pair = &pairs[0];
  let Calcit::List(xs) = pair else {
    return Err(format!("let binding expects a pair, got: {pair}"));
  };
  if xs.len() != 2 {
    return Err(format!("let binding pair must have 2 elements, got {}", xs.len()));
  }
  let var_name = match &xs[0] {
    Calcit::Local(CalcitLocal { sym, .. }) => sym.to_string(),
    Calcit::Symbol { sym, .. } => sym.to_string(),
    other => return Err(format!("let binding expected symbol, got: {other}")),
  };
  let may_escape = closure::let_pairs_may_escape(&var_name, &pairs[1..], body);
  emit_scoped_let(ctx, &var_name, &xs[1], may_escape, |ctx| emit_let_pairs(ctx, &pairs[1..], body))
}

/// Emit WASM for `let` expression returning `F64`.
pub(super) fn emit_let(ctx: &mut WasmGenCtx, body: &[Calcit]) -> Result<(), String> {
  emit_let_as_repr(ctx, body, NativeValRepr::F64)
}

pub(super) fn emit_let_as_repr(ctx: &mut WasmGenCtx, body: &[Calcit], dst_repr: NativeValRepr) -> Result<(), String> {
  if body.is_empty() {
    emit_unit_const_repr(ctx, dst_repr);
    return Ok(());
  }

  let pair = &body[0];
  let rest = &body[1..];

  match pair {
    Calcit::Nil | Calcit::Unit => emit_body_as_repr(ctx, rest, dst_repr),
    Calcit::List(xs) if xs.is_empty() => emit_body_as_repr(ctx, rest, dst_repr),
    Calcit::List(xs) if xs.len() == 2 => {
      let var_name = match &xs[0] {
        Calcit::Local(CalcitLocal { sym, .. }) => sym.to_string(),
        Calcit::Symbol { sym, .. } => sym.to_string(),
        other => return Err(format!("let binding expected symbol, got: {other}")),
      };
      if rest.len() == 1
        && is_direct_nil_to_option_call_on_var(&rest[0], &var_name)
        && let Some(lowered) = lower_nil_to_option_target(ctx, &xs[1])?
      {
        return emit_expr_as_repr(ctx, &lowered, dst_repr);
      }
      let may_escape = closure::closure_name_may_escape(&var_name, rest);
      emit_scoped_let(ctx, &var_name, &xs[1], may_escape, |ctx| {
        // Flatten nested lets while retaining each binding's lexical scope.
        if rest.len() == 1
          && let Calcit::List(inner) = &rest[0]
          && let Some(Calcit::Syntax(CalcitSyntax::CoreLet, _)) = inner.first()
        {
          let inner_body: Vec<Calcit> = inner.drop_left().to_vec();
          return emit_let_as_repr(ctx, &inner_body, dst_repr);
        }
        emit_body_as_repr(ctx, rest, dst_repr)
      })
    }
    _ => Err(format!("unsupported let binding form: {pair}")),
  }
}

pub(super) fn match_branches<'a>(branches: impl Iterator<Item = &'a Calcit>) -> Vec<&'a Calcit> {
  let branches: Vec<_> = branches.collect();
  match branches.as_slice() {
    [Calcit::EnumDef(_), Calcit::List(table)] => table.iter().filter(|branch| !matches!(branch, Calcit::Nil)).collect(),
    _ => branches,
  }
}

/// Emit WASM for `match` expression (pattern matching on enums).
///
/// Preprocessed form: [value_expr, (pattern body), (pattern body), ...]
/// Each pattern is either `_` (wildcard) or `(:tag binding1 binding2 ...)`.
/// The value must be an enum — we read its tag_id at offset 8 and compare.
///
/// Compilation strategy: nested if/else chain comparing the tag_id.
///   evaluate value → store pointer in temp local
///   load tag_id from pointer
///   if tag == :variant1_id then { bind payloads; body1 }
///   else if tag == :variant2_id then { bind payloads; body2 }
///   else { wildcard_body or 0.0 }
pub(super) fn emit_match(ctx: &mut WasmGenCtx, args: &[Calcit], expr: &Calcit) -> Result<(), String> {
  if args.is_empty() {
    return Err("match requires a value and branches".into());
  }

  let storage = infer_wasm_evidence(ctx, expr).storage;

  if let Some(shape) = calcit_core::codegen::destruct_list_match_shape(args) {
    return emit_destruct_list_match(ctx, &shape, &storage);
  }

  // Collect branches: separate tag branches and wildcard
  let mut branches = match_branches(args.iter().skip(1));
  let subject_ev = infer_wasm_value_evidence(ctx, &args[0]);
  if let Some(shape) = subject_ev.as_ref().and_then(|ev| ev.enum_slots.as_ref()) {
    shape.retain_branches(&mut branches);
  }
  let mut tag_branches: Vec<(&Calcit, &Calcit)> = Vec::new(); // (pattern, body)
  let mut wildcard_body: Option<&Calcit> = None;

  for branch in branches {
    let Calcit::List(pair) = branch else {
      return Err(format!("match branch expected a pair, got: {branch}"));
    };
    if pair.len() != 2 {
      return Err(format!("match branch expected 2 elements, got {}", pair.len()));
    }
    let pattern = &pair[0];
    let body = &pair[1];

    match pattern {
      // Wildcard
      Calcit::Symbol { sym, .. } | Calcit::Local(CalcitLocal { sym, .. }) if sym.as_ref() == "_" => {
        wildcard_body = Some(body);
      }
      // Tag pattern: (:tag binding1 binding2 ...)
      Calcit::List(_) => {
        tag_branches.push((pattern, body));
      }
      other => return Err(format!("unsupported match pattern: {other}")),
    }
  }

  // Direct consumer fast path: match directly on an OptionHeapPtrI32 field/payload
  // using `i32.eqz` / raw ptr unwrapping without materializing a heap Option.
  let is_option_match = tag_branches.iter().all(|(pattern, _)| {
    let Calcit::List(pat_xs) = pattern else {
      return false;
    };
    matches!(
      (pat_xs.first(), pat_xs.len()),
      (Some(Calcit::Tag(t)), 1) if t.ref_str() == "none"
    ) || matches!(
      (pat_xs.first(), pat_xs.len()),
      (Some(Calcit::Tag(t)), 2) if t.ref_str() == "some"
    )
  });
  if is_option_match && let Some((raw_opt, inner_ty)) = try_emit_direct_niche_option_i32(ctx, &args[0])? {
    let num_tag_branches = tag_branches.len();
    if num_tag_branches == 0 {
      if let Some(body) = wildcard_body {
        emit_storage_value(ctx, body, NativeValRepr::F64, &storage)?;
      } else {
        ctx.emit(f64_const(0.0));
      }
      return Ok(());
    }
    let after_subject_resets = ctx.reset_initialized_atoms.clone();
    let mut joined_resets: Option<HashSet<String>> = None;
    for (i, (pattern, body)) in tag_branches.iter().enumerate() {
      let Calcit::List(pat_xs) = pattern else { unreachable!() };
      let Calcit::Tag(t) = &pat_xs[0] else { unreachable!() };
      let is_none = t.ref_str() == "none";
      ctx.emit(Instruction::LocalGet(raw_opt));
      if is_none {
        ctx.emit(Instruction::I32Eqz);
      } else {
        ctx.emit(Instruction::I32Const(0));
        ctx.emit(Instruction::I32Ne);
      }
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      ctx.block_depth += 1;

      let mut saved_binding: Option<(String, Option<WasmTypeEvidence>)> = None;
      if !is_none {
        let binding = &pat_xs[1];
        let bind_name = match binding {
          Calcit::Local(CalcitLocal { sym, .. }) => sym.to_string(),
          Calcit::Symbol { sym, .. } => sym.to_string(),
          other => return Err(format!("match binding expected symbol, got: {other}")),
        };
        if bind_name != "_" {
          let mut bound_ev = WasmTypeEvidence::contract(resolve_match_payload_type(binding, inner_ty.clone()));
          bound_ev.storage = if type_evidence::contains_open_dynamic(&inner_ty)
            || subject_ev.as_ref().is_some_and(|ev| ev.storage == OpenStorage::Boxed)
          {
            OpenStorage::Boxed
          } else {
            let field_storage = subject_ev.as_ref().map(|ev| ev.storage.field("some", 0)).unwrap_or_default();
            if field_storage != OpenStorage::Unspecified {
              field_storage
            } else {
              OpenStorage::Unspecified
            }
          };
          let bind_repr = NativeValRepr::from_type_annotation(&bound_ev.annotation);
          ctx.emit(Instruction::LocalGet(raw_opt));
          emit_convert_repr(ctx, NativeValRepr::HeapPtrI32, bind_repr);
          let idx = ctx.declare_local_with_repr(&bind_name, bind_repr);
          saved_binding = Some((bind_name.clone(), ctx.local_types.get(&bind_name).cloned()));
          ctx.local_types.insert(bind_name, bound_ev);
          ctx.emit(Instruction::LocalSet(idx));
        }
      }

      ctx.reset_initialized_atoms.clone_from(&after_subject_resets);
      emit_storage_value(ctx, body, NativeValRepr::F64, &storage)?;
      match &mut joined_resets {
        Some(acc) => acc.retain(|k| ctx.reset_initialized_atoms.contains(k)),
        None => joined_resets = Some(ctx.reset_initialized_atoms.clone()),
      }
      if let Some((bind_name, prev_ev)) = saved_binding {
        if let Some(ev) = prev_ev {
          ctx.local_types.insert(bind_name, ev);
        } else {
          ctx.local_types.remove(&bind_name);
        }
      }

      ctx.emit(Instruction::Else);
      if i == num_tag_branches - 1 {
        ctx.reset_initialized_atoms.clone_from(&after_subject_resets);
        if let Some(wb) = wildcard_body {
          emit_storage_value(ctx, wb, NativeValRepr::F64, &storage)?;
        } else {
          ctx.emit(f64_const(0.0));
        }
        match &mut joined_resets {
          Some(acc) => acc.retain(|k| ctx.reset_initialized_atoms.contains(k)),
          None => joined_resets = Some(ctx.reset_initialized_atoms.clone()),
        }
      }
    }
    ctx.reset_initialized_atoms = joined_resets.unwrap_or(after_subject_resets);
    for _ in 0..num_tag_branches {
      ctx.block_depth -= 1;
      ctx.emit(Instruction::End);
    }
    return Ok(());
  }

  // Evaluate the enum subject as an i32 pointer and read `[count:u16 @ 0][layout_id:u16 @ 2][tag_id:u32 @ 4]`.
  let enum_ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let count_local = emit_load_enum_count_i32(ctx, enum_ptr);
  let tag_local = emit_load_enum_tag_i32(ctx, enum_ptr);
  let layout_local = (ctx.enum_layouts.max_layout_id > 0).then(|| emit_load_enum_layout_id_i32(ctx, enum_ptr));

  // Generate nested if/else chain
  let num_tag_branches = tag_branches.len();
  if num_tag_branches == 0 {
    // Only wildcard
    if let Some(body) = wildcard_body {
      emit_storage_value(ctx, body, NativeValRepr::F64, &storage)?;
    } else {
      ctx.emit(f64_const(0.0));
    }
    return Ok(());
  }

  let subject_ty = subject_ev
    .as_ref()
    .map(|ev| expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation)));
  let anon_enum = match &args[0] {
    Calcit::List(xs)
      if xs.len() >= 2 && matches!(xs.first(), Some(Calcit::Proc(CalcitProc::NativeEnum | CalcitProc::NativeEnumNew))) =>
    {
      if let Some(Calcit::Tag(t)) = xs.get(1) {
        let payloads = xs.iter().skip(2).map(|p| infer_wasm_value_evidence(ctx, p)).collect::<Vec<_>>();
        Some((t.ref_str().to_owned(), payloads))
      } else {
        None
      }
    }
    _ => None,
  };

  // For each tag branch we emit:
  //   if (tag_local == variant_tag_id) then { bind payloads; body }
  //   else { next branch or wildcard }
  // The generic match still evaluates its whole subject once. Retain the
  // known element layout when destruct-list receives a computed list.
  let destruct_head = calcit_core::codegen::destruct_list_subject(&args[0])
    .and_then(|list| infer_wasm_value_evidence(ctx, list))
    .and_then(|list| list.known_list_element());

  let after_subject_resets = ctx.reset_initialized_atoms.clone();
  let mut joined_resets: Option<HashSet<String>> = None;
  for (i, (pattern, body)) in tag_branches.iter().enumerate() {
    let Calcit::List(pat_xs) = pattern else {
      return Err(format!("match pattern expected list, got: {pattern}"));
    };
    let tag_str = match &pat_xs[0] {
      Calcit::Tag(t) => t.to_string(),
      other => return Err(format!("match pattern expected tag, got: {other}")),
    };
    let tag_id = *ctx
      .tag_index
      .get(&tag_str)
      .ok_or_else(|| format!("unknown tag in match pattern: {tag_str}"))?;

    // Compare: tag_local == tag_id && count_local == binding_count
    let binding_count = pat_xs.len() - 1;
    ctx.emit(Instruction::LocalGet(tag_local));
    ctx.emit(Instruction::I32Const(tag_id as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::LocalGet(count_local));
    ctx.emit(Instruction::I32Const(binding_count as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::I32And);

    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    ctx.block_depth += 1;

    let known_enum_def = subject_ty.as_ref().and_then(|ty| ty.resolve_to_enum());
    let compact_variant = known_enum_def
      .as_ref()
      .and_then(|def| ctx.enum_layouts.get_for_def(def, &tag_str, binding_count))
      .map(|(id, l)| (id, l.clone()));

    // Bind payload variables from enum fields
    let mut saved_types: Vec<(String, Option<WasmTypeEvidence>)> = Vec::with_capacity(binding_count);
    for bind_idx in 0..binding_count {
      let binding = &pat_xs[1 + bind_idx];
      let bind_name = match binding {
        Calcit::Local(CalcitLocal { sym, .. }) => sym.to_string(),
        Calcit::Symbol { sym, .. } => sym.to_string(),
        other => return Err(format!("match binding expected symbol, got: {other}")),
      };
      if bind_name == "_" {
        continue;
      }
      let known_payload = subject_ev
        .as_ref()
        .and_then(|ev| ev.enum_slots.as_ref())
        .and_then(|shape| shape.known_payload(&tag_str, bind_idx));
      let bound_ev = if bind_idx == 0
        && tag_str == "some"
        && let Some(head) = &destruct_head
      {
        Some(head.clone())
      } else if let Some(slot) = known_payload {
        Some(WasmTypeEvidence {
          storage: slot.aggregate_storage.clone(),
          ..WasmTypeEvidence::contract(slot.ty.clone())
        })
      } else if let Some((anon_tag, anon_payloads)) = &anon_enum
        && anon_tag == &tag_str
      {
        anon_payloads.get(bind_idx).cloned().flatten()
      } else if let Some(ty) = &subject_ty
        && let Some(enum_def) = known_enum_def.as_ref()
        && let Some(variant) = enum_def.find_variant_by_name(&tag_str)
      {
        let type_args = match ty.as_ref() {
          CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => args.as_slice(),
          _ => &[],
        };
        let bindings: TypeBindings = enum_def.generics().iter().cloned().zip(type_args.iter().cloned()).collect();
        variant
          .payload_types()
          .get(bind_idx)
          .map(|pt| replace_unbound_type_vars_with_never(&pt.substitute_type_vars(&bindings)))
          .filter(|pt| !pt.contains_type_var())
          .map(|sub_pt| WasmTypeEvidence {
            storage: if type_evidence::contains_open_dynamic(&variant.payload_types()[bind_idx])
              || type_evidence::contains_open_dynamic(&sub_pt)
              || subject_ev.as_ref().is_some_and(|ev| ev.storage == OpenStorage::Boxed)
            {
              OpenStorage::Boxed
            } else {
              subject_ev
                .as_ref()
                .map(|ev| ev.storage.field(&tag_str, bind_idx))
                .unwrap_or_default()
            },
            ..WasmTypeEvidence::contract(resolve_match_payload_type(binding, sub_pt))
          })
      } else if matches!(subject_ty.as_deref(), Some(CalcitTypeAnnotation::AnonymousEnum))
        || subject_ev.as_ref().is_some_and(|ev| ev.storage == OpenStorage::Boxed)
      {
        Some(WasmTypeEvidence {
          storage: OpenStorage::Boxed,
          ..WasmTypeEvidence::contract(resolve_match_payload_type(binding, DYNAMIC_TYPE.clone()))
        })
      } else {
        None
      };
      let bind_repr = bound_ev
        .as_ref()
        .filter(|ev| ev.storage != OpenStorage::Boxed)
        .map_or(NativeValRepr::F64, |ev| NativeValRepr::from_type_annotation(&ev.annotation));
      let flat_unbox_tag = (destruct_head.is_none() || bind_idx != 0 || tag_str != "some")
        .then(|| {
          bound_ev.as_ref().and_then(|ev| {
            (ev.storage != OpenStorage::Boxed)
              .then(|| heap::ScalarKindTag::from_type_annotation(&ev.annotation))
              .filter(|&tag| tag != heap::ScalarKindTag::Unknown)
          })
        })
        .flatten();
      let emit_load_flat_enum_payload = |ctx: &mut WasmGenCtx| {
        emit_load_enum_payload_as_f64(ctx, enum_ptr, bind_idx);
        if let Some(tag) = flat_unbox_tag {
          let raw = ctx.alloc_local();
          ctx.emit(Instruction::LocalSet(raw));
          heap::emit_unbox_local_by_scalar_tag(ctx, raw, tag);
          ctx.emit(Instruction::LocalGet(raw));
        }
        emit_unbox_f64_to_repr(ctx, bind_repr);
      };
      if let Some(slot) = known_payload.filter(|slot| slot.boxed_by_constructor) {
        emit_load_enum_payload_as_f64(ctx, enum_ptr, bind_idx);
        if proven_scalar_kind(&expand_wasm_value_type(&slot.ty)).is_some() {
          ctx.emit(Instruction::I32TruncF64U);
          ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
        }
        emit_unbox_f64_to_repr(ctx, bind_repr);
      } else if let (Some(layout_id_local), Some((expected_layout_id, compact_layout))) = (layout_local, &compact_variant) {
        ctx.emit(Instruction::LocalGet(layout_id_local));
        ctx.emit(Instruction::I32Const(i32::from(*expected_layout_id)));
        ctx.emit(Instruction::I32Eq);
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(bind_repr.val_type())));
        emit_load_struct_field_as_repr(ctx, enum_ptr, compact_layout.fields[bind_idx], bind_repr);
        ctx.emit(Instruction::Else);
        emit_load_flat_enum_payload(ctx);
        ctx.emit(Instruction::End);
      } else {
        emit_load_flat_enum_payload(ctx);
      }
      let idx = ctx.declare_local_with_repr(&bind_name, bind_repr);
      saved_types.push((bind_name.clone(), ctx.local_types.get(&bind_name).cloned()));
      if let Some(ev) = bound_ev {
        ctx.local_types.insert(bind_name, ev);
      } else {
        ctx.local_types.remove(&bind_name);
      }
      ctx.emit(Instruction::LocalSet(idx));
    }

    // Emit body
    ctx.reset_initialized_atoms.clone_from(&after_subject_resets);
    emit_storage_value(ctx, body, NativeValRepr::F64, &storage)?;
    match &mut joined_resets {
      Some(acc) => acc.retain(|k| ctx.reset_initialized_atoms.contains(k)),
      None => joined_resets = Some(ctx.reset_initialized_atoms.clone()),
    }

    for (bind_name, prev_ev) in saved_types {
      if let Some(ev) = prev_ev {
        ctx.local_types.insert(bind_name, ev);
      } else {
        ctx.local_types.remove(&bind_name);
      }
    }

    ctx.emit(Instruction::Else);
    // If this is the last tag branch, emit wildcard or default
    if i == num_tag_branches - 1 {
      ctx.reset_initialized_atoms.clone_from(&after_subject_resets);
      if let Some(wb) = wildcard_body {
        emit_storage_value(ctx, wb, NativeValRepr::F64, &storage)?;
      } else {
        ctx.emit(f64_const(0.0));
      }
      match &mut joined_resets {
        Some(acc) => acc.retain(|k| ctx.reset_initialized_atoms.contains(k)),
        None => joined_resets = Some(ctx.reset_initialized_atoms.clone()),
      }
    }
    // Otherwise the next iteration will emit the next if/else inside this else block
  }
  ctx.reset_initialized_atoms = joined_resets.unwrap_or(after_subject_resets);

  // Close all the if/else blocks (one End per branch)
  for _ in 0..num_tag_branches {
    ctx.block_depth -= 1;
    ctx.emit(Instruction::End);
  }

  Ok(())
}

// Only rows produced by diff-triple on two immutable, literal Tag-keyed maps
// carry this proof. Group keys by the layouts of both values to emit a body once per layout.
fn emit_common_row_body(
  ctx: &mut WasmGenCtx,
  head: &str,
  rows: &BTreeMap<String, [LiteralField; 2]>,
  element: &WasmTypeEvidence,
  body: &Calcit,
  result_storage: &OpenStorage,
) -> Result<(), String> {
  let mut groups: Vec<(&[LiteralField; 2], Vec<u32>)> = Vec::new();
  for (key, fields) in rows {
    let tag = ctx
      .tag_index
      .get(key)
      .copied()
      .ok_or_else(|| format!("E_WASM_TARGET: missing literal row tag {key}"))?;
    if let Some((_, keys)) = groups.iter_mut().find(|(layout, _)| *layout == fields) {
      keys.push(tag);
    } else {
      groups.push((fields, vec![tag]));
    }
  }
  let row = ctx.locals[head];
  let before = ctx.reset_initialized_atoms.clone();
  let mut common_resets: Option<HashSet<String>> = None;
  let mut branches = 0;
  for (index, (fields, keys)) in groups.iter().enumerate() {
    if index + 1 < groups.len() {
      for (k, tag) in keys.iter().enumerate() {
        ctx.emit(Instruction::LocalGet(row));
        ctx.emit(Instruction::I32TruncF64U);
        ctx.emit(Instruction::F64Load(mem_arg_f64(8)));
        ctx.emit(f64_const(*tag as f64));
        ctx.emit(Instruction::F64Eq);
        if k > 0 {
          ctx.emit(Instruction::I32Or);
        }
      }
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      ctx.block_depth += 1;
      branches += 1;
    }
    let mut value = element.clone();
    value.annotation = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
      Arc::new(CalcitTypeAnnotation::Tag),
      fields[0].ty.clone(),
      fields[1].ty.clone(),
    ])));
    value.element_constructor = Some(ListConstructors::Row(Arc::new((*fields).clone())));
    ctx.local_types.insert(head.to_owned(), value);
    ctx.reset_initialized_atoms.clone_from(&before);
    emit_storage_value(ctx, body, NativeValRepr::F64, result_storage)?;
    if let Some(known) = &mut common_resets {
      known.retain(|k| ctx.reset_initialized_atoms.contains(k));
    } else {
      common_resets = Some(ctx.reset_initialized_atoms.clone());
    }
    if index + 1 < groups.len() {
      ctx.emit(Instruction::Else);
    }
  }
  for _ in 0..branches {
    ctx.block_depth -= 1;
    ctx.emit(Instruction::End);
  }
  ctx.reset_initialized_atoms = common_resets.ok_or("E_WASM_TARGET: expected a nonempty common row layout")?;
  Ok(())
}

/// Lowers `match (destruct-list xs) ((:none) a) ((:some h t) b)` with the same
/// list primitives `destruct-list` uses, without allocating the enum.
pub(super) fn emit_destruct_list_match(
  ctx: &mut WasmGenCtx,
  shape: &calcit_core::codegen::DestructListMatch<'_>,
  result_storage: &OpenStorage,
) -> Result<(), String> {
  if super::type_evidence::destruct_list_subject_is_known_empty(shape, &ctx.local_types) {
    // The recognizer requires an already-evaluated local as the subject.
    return emit_storage_value(ctx, shape.none_body, NativeValRepr::F64, result_storage);
  }
  let subject_ev = infer_wasm_value_evidence(ctx, shape.subject);
  let elem_ev = subject_ev.as_ref().and_then(|ev| {
    if let Some(element) = ev.known_list_element() {
      return Some(element);
    }
    let expanded = CalcitTypeAnnotation::expand_schema_alias(&ev.annotation);
    match expanded.as_ref() {
      CalcitTypeAnnotation::List(elem) => Some(WasmTypeEvidence {
        storage: ev.storage.item(&Calcit::Number(0.0)),
        set_member_types: ev.set_member_types.clone(),
        ..WasmTypeEvidence::contract(elem.clone())
      }),
      _ => None,
    }
  });
  emit_ds_empty(ctx, std::slice::from_ref(shape.subject))?;
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Ne);
  let after_cond_resets = ctx.reset_initialized_atoms.clone();
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.block_depth += 1;
  emit_storage_value(ctx, shape.none_body, NativeValRepr::F64, result_storage)?;
  let none_resets = std::mem::replace(&mut ctx.reset_initialized_atoms, after_cond_resets);
  ctx.emit(Instruction::Else);
  let prev_head = shape.head.and_then(|h| ctx.local_types.get(h.as_ref()).cloned());
  let prev_tail = shape.tail.and_then(|t| ctx.local_types.get(t.as_ref()).cloned());
  if let Some(head) = shape.head {
    emit_list_nth(ctx, &[shape.subject.to_owned(), Calcit::Number(0.0)])?;
    let idx = ctx.declare_local(head);
    if let Some(ev) = &elem_ev {
      ctx.local_types.insert(head.to_string(), ev.clone());
    } else {
      ctx.local_types.remove(head.as_ref());
    }
    ctx.emit(Instruction::LocalSet(idx));
  }
  if let Some(tail) = shape.tail {
    emit_list_rest(ctx, std::slice::from_ref(shape.subject))?;
    let idx = ctx.declare_local(tail);
    let tail_ev = subject_ev.as_ref().map(|ev| {
      let rest_ty = |ty: &Arc<CalcitTypeAnnotation>| -> Arc<CalcitTypeAnnotation> {
        match expand_wasm_value_type(ty).as_ref() {
          CalcitTypeAnnotation::Tuple(slots) => {
            if slots.len() > 1 {
              Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(slots[1..].to_vec())))
            } else {
              Arc::new(CalcitTypeAnnotation::List(calcit_core::calcit::type_annotation::NEVER_TYPE.clone()))
            }
          }
          _ => ty.clone(),
        }
      };
      WasmTypeEvidence {
        storage: match &ev.storage {
          OpenStorage::List(items) => OpenStorage::List(items.get(1..).unwrap_or_default().into()),
          other => other.clone(),
        },
        element_constructor: match &ev.element_constructor {
          Some(ListConstructors::AtIndex(i, inner)) => i.checked_sub(1).map(|n| ListConstructors::AtIndex(n, inner.clone())),
          Some(ListConstructors::Row(_)) => None,
          fact => fact.clone(),
        },
        annotation: rest_ty(&ev.annotation),
        codec_hint: ev.codec_hint.as_ref().map(rest_ty),
        ..ev.clone()
      }
    });
    if let Some(ev) = &tail_ev {
      ctx.local_types.insert(tail.to_string(), ev.clone());
    } else {
      ctx.local_types.remove(tail.as_ref());
    }
    ctx.emit(Instruction::LocalSet(idx));
  }
  if let (Some(head), Some(element), Some(ListConstructors::RowsByTag(rows))) = (
    shape.head,
    elem_ev.as_ref(),
    subject_ev.as_ref().and_then(|ev| ev.element_constructor.as_ref()),
  ) {
    emit_common_row_body(ctx, head, rows, element, shape.some_body, result_storage)?;
  } else {
    emit_storage_value(ctx, shape.some_body, NativeValRepr::F64, result_storage)?;
  }
  ctx.reset_initialized_atoms.retain(|k| none_resets.contains(k));
  if let Some(head) = shape.head {
    if let Some(ev) = prev_head {
      ctx.local_types.insert(head.to_string(), ev);
    } else {
      ctx.local_types.remove(head.as_ref());
    }
  }
  if let Some(tail) = shape.tail {
    if let Some(ev) = prev_tail {
      ctx.local_types.insert(tail.to_string(), ev);
    } else {
      ctx.local_types.remove(tail.as_ref());
    }
  }
  ctx.block_depth -= 1;
  ctx.emit(Instruction::End);
  Ok(())
}
