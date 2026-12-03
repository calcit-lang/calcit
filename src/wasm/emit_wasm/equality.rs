use super::*;

/// Evaluate numeric `expr` as an unboxed f64, unboxing `Boxed(Number)` with a runtime tag check.
pub(super) fn emit_number_expr_unboxed(ctx: &mut WasmGenCtx, expr: &Calcit) -> Result<(), String> {
  if infer_wasm_evidence(ctx, expr).storage == OpenStorage::Boxed {
    let local = ctx.alloc_local();
    emit_expr(ctx, expr)?;
    ctx.emit(Instruction::LocalSet(local));
    emit_unbox_boxed_number_local(ctx, local);
    Ok(())
  } else {
    emit_expr(ctx, expr)
  }
}

pub(super) fn emit_unbox_boxed_number_local(ctx: &mut WasmGenCtx, local: u32) {
  let number = emit_has_heap_tag(ctx, local, "number");
  ctx.emit(Instruction::LocalGet(number));
  ctx.emit(Instruction::I32Eqz);
  ctx.begin_block_if();
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalGet(local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
}

fn emit_unbox_number_operands(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  let boxed = [&args[0], &args[1]].map(|arg| infer_wasm_evidence(ctx, arg).storage == OpenStorage::Boxed);
  if boxed.iter().any(|known| *known) {
    // Native evaluates both operands before checking their kinds.
    let values = [ctx.alloc_local(), ctx.alloc_local()];
    for (expr, local) in args.iter().zip(values) {
      emit_expr(ctx, expr)?;
      ctx.emit(Instruction::LocalSet(local));
    }
    for (local, is_boxed) in values.into_iter().zip(boxed) {
      if is_boxed {
        emit_unbox_boxed_number_local(ctx, local);
      } else {
        ctx.emit(Instruction::LocalGet(local));
      }
    }
  } else {
    emit_expr(ctx, &args[0])?;
    emit_expr(ctx, &args[1])?;
  }
  Ok(())
}

pub(super) fn emit_binary(ctx: &mut WasmGenCtx, instr: Instruction<'static>, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 2 {
    return Err(format!("{instr:?} expects 2 args, got {}", args.len()));
  }
  emit_unbox_number_operands(ctx, args)?;
  ctx.emit(instr);
  Ok(())
}

pub(super) fn emit_cmp(ctx: &mut WasmGenCtx, instr: Instruction<'static>, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 2 {
    return Err(format!("{instr:?} expects 2 args, got {}", args.len()));
  }
  // select (f64.const 1) (f64.const 0) (cmp a b)
  ctx.emit(f64_const(1.0));
  ctx.emit(f64_const(0.0));
  emit_unbox_number_operands(ctx, args)?;
  ctx.emit(instr);
  ctx.emit(Instruction::Select);
  Ok(())
}

/// Numeric ordering cannot recover a Number proof from an erased scalar:
/// nil, Bool and Tag can have exactly the same f64 representation.
pub(super) fn emit_numeric_cmp(ctx: &mut WasmGenCtx, instr: Instruction<'static>, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "numeric comparison")?;
  let mut mismatch = false;
  for operand in args {
    let annotation = infer_wasm_static_type(ctx, operand)
      .ok_or_else(|| "E_WASM_NIL_TYPE_EVIDENCE: numeric comparison requires concrete operand types before scalar erasure".to_owned())?;
    let proof = annotation.prove_with_bindings(&CalcitTypeAnnotation::Number, &mut TypeBindings::new());
    if proof.is_mismatch() {
      mismatch = true;
    } else if !proof.is_proven() {
      return Err(format!(
        "E_WASM_NIL_TYPE_EVIDENCE: numeric comparison cannot distinguish Number from an open `{}` operand",
        annotation.to_brief_string()
      ));
    }
  }
  if mismatch {
    // Native evaluates every argument, in order, before the proc rejects its
    // types. Retain those effects and errors rather than folding to a trap early.
    for operand in args {
      emit_expr(ctx, operand)?;
      ctx.emit(Instruction::Drop);
    }
    ctx.emit(Instruction::Unreachable);
    Ok(())
  } else {
    emit_cmp(ctx, instr, args)
  }
}

/// Emits an i32 local that is 1 when the f64 value is a live heap value: an
/// integer inside the allocated heap whose header (ptr-8) carries `HEAP_MAGIC`.
/// This is the same test `type-of` uses. The cheap range check comes first and
/// memory is read only after the range and integer checks, so plain numbers
/// (including fractions in the heap address range) never touch it.
#[allow(private_interfaces)]
pub(super) fn emit_is_heap_value(ctx: &mut WasmGenCtx, value: u32) -> u32 {
  let result = ctx.alloc_local_typed(ValType::I32);
  if let Some(&is_heap_idx) = ctx.runtime_fn_index.get("__rt_is_heap_ptr") {
    ctx.emit(Instruction::LocalGet(value));
    ctx.emit(Instruction::Call(is_heap_idx));
    ctx.emit(Instruction::LocalSet(result));
    return result;
  }
  let in_heap = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::LocalSet(result));

  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(f64_const((HEAP_BASE + 8) as f64));
  ctx.emit(Instruction::F64Ge);
  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalSet(in_heap));

  ctx.emit(Instruction::LocalGet(in_heap));
  ctx.begin_block_if();
  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::I32Const(HEAP_MAGIC));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::LocalSet(result));
  ctx.emit(Instruction::End);
  result
}

/// Emits an i32 boolean (`1` = truthy, `0` = falsy) on the stack for a
/// runtime f64 value, inspecting heap tags for boxed `nil` and `bool` values.
#[allow(private_interfaces)]
pub(super) fn emit_value_is_truthy_i32(ctx: &mut WasmGenCtx, value: u32) {
  let nil_tag = ctx.tag_index.get("nil").copied().map(|tag| tag as i32);
  let bool_tag = ctx.tag_index.get("bool").copied().map(|tag| tag as i32);
  if nil_tag.is_none() && bool_tag.is_none() {
    ctx.emit(Instruction::LocalGet(value));
    ctx.emit(f64_const(0.0));
    ctx.emit(Instruction::F64Ne);
    return;
  }
  let is_heap = emit_is_heap_value(ctx, value);
  ctx.emit(Instruction::LocalGet(is_heap));
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  let tag = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::I32Const(4));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalSet(tag));
  let mut opened_if = 0usize;
  if let Some(nil_tag) = nil_tag {
    ctx.emit(Instruction::LocalGet(tag));
    ctx.emit(Instruction::I32Const(nil_tag));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::Else);
    opened_if += 1;
  }
  if let Some(bool_tag) = bool_tag {
    ctx.emit(Instruction::LocalGet(tag));
    ctx.emit(Instruction::I32Const(bool_tag));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
    ctx.emit(Instruction::LocalGet(value));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
    ctx.emit(f64_const(0.0));
    ctx.emit(Instruction::F64Ne);
    ctx.emit(Instruction::Else);
    opened_if += 1;
  }
  ctx.emit(Instruction::I32Const(1));
  for _ in 0..opened_if {
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::End);
}

pub(super) fn emit_has_heap_tag(ctx: &mut WasmGenCtx, value: u32, tag_name: &str) -> u32 {
  let expected_tag = get_type_tag(ctx, tag_name) as i32;
  let result = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::LocalSet(result));
  let is_heap = emit_is_heap_value(ctx, value);
  ctx.emit(Instruction::LocalGet(is_heap));
  ctx.begin_block_if();
  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::I32Const(4));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::I32Const(expected_tag));
  ctx.emit(Instruction::I32Eq);
  ctx.emit(Instruction::LocalSet(result));
  ctx.emit(Instruction::End);
  result
}

pub(super) fn emit_unbox_scalar_if_tag(ctx: &mut WasmGenCtx, local: u32, tag_name: &str, replace_with_zero: bool) {
  if !ctx.tag_index.contains_key(tag_name) {
    return;
  }
  let has_tag = emit_has_heap_tag(ctx, local, tag_name);
  ctx.emit(Instruction::LocalGet(has_tag));
  ctx.begin_block_if();
  if replace_with_zero {
    ctx.emit(f64_const(0.0));
  } else {
    ctx.emit(Instruction::LocalGet(local));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  }
  ctx.emit(Instruction::LocalSet(local));
  ctx.emit(Instruction::End);
}

pub(super) fn type_may_hold_bool(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  let expanded = expand_wasm_value_type(ty);
  if proven_scalar_kind(&expanded) == Some("bool") {
    return true;
  }
  expanded
    .resolve_to_union()
    .and_then(|union_def| union_def.checked_members().ok())
    .is_some_and(|members| {
      members
        .iter()
        .any(|member| member.kind == crate::wasm::host::calcit::UnionMemberKind::Bool)
    })
}

fn expr_may_hold_boxed_scalar(ctx: &WasmGenCtx, expr: &Calcit, ev: &WasmTypeEvidence) -> bool {
  let ty = expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation));
  if proven_scalar_kind(&ty) == Some("number") {
    return ctx.has_boxed_json_scalars
      && (ev.storage == OpenStorage::Boxed
        || ((type_evidence::contains_open_dynamic(&ev.annotation)
          || ev.scalar_origin.as_ref().is_some_and(type_evidence::contains_open_dynamic))
          && ev.storage != OpenStorage::RawScalar
          && !matches!(
            expr,
            Calcit::Number(_) | Calcit::Bool(_) | Calcit::Nil | Calcit::Unit | Calcit::Tag(_)
          )));
  }
  ev.storage == OpenStorage::Boxed
    || !expr_is_guaranteed_unboxed_scalar(ctx, expr)
    || (type_evidence::contains_open_dynamic(&ev.annotation)
      && ev.storage != OpenStorage::RawScalar
      && !matches!(
        expr,
        Calcit::Number(_) | Calcit::Bool(_) | Calcit::Nil | Calcit::Unit | Calcit::Tag(_)
      ))
}

pub(super) fn emit_normalize_proven_scalar_pair(ctx: &mut WasmGenCtx, left_expr: &Calcit, right_expr: &Calcit, a: u32, b: u32) {
  let left_ev = infer_wasm_evidence(ctx, left_expr);
  let right_ev = infer_wasm_evidence(ctx, right_expr);
  let left_type = expand_wasm_value_type(left_ev.scalar_origin.as_ref().unwrap_or(&left_ev.annotation));
  let right_type = expand_wasm_value_type(right_ev.scalar_origin.as_ref().unwrap_or(&right_ev.annotation));
  let left_boxed = expr_may_hold_boxed_scalar(ctx, left_expr, &left_ev);
  let right_boxed = expr_may_hold_boxed_scalar(ctx, right_expr, &right_ev);
  match (proven_scalar_kind(&left_type), proven_scalar_kind(&right_type)) {
    (Some("bool"), Some("bool")) => {
      if left_boxed {
        emit_unbox_scalar_if_tag(ctx, a, "bool", false);
      }
      if right_boxed {
        emit_unbox_scalar_if_tag(ctx, b, "bool", false);
      }
    }
    (Some("nil"), Some("nil")) => {
      if left_boxed {
        emit_unbox_scalar_if_tag(ctx, a, "nil", true);
      }
      if right_boxed {
        emit_unbox_scalar_if_tag(ctx, b, "nil", true);
      }
    }
    (Some(kind), _) if !left_boxed && right_boxed => {
      emit_unbox_scalar_if_tag(ctx, b, kind, matches!(kind, "nil" | "unit"));
    }
    (_, Some(kind)) if !right_boxed && left_boxed => {
      emit_unbox_scalar_if_tag(ctx, a, kind, matches!(kind, "nil" | "unit"));
    }
    _ if type_may_hold_bool(&left_type) && type_may_hold_bool(&right_type) => {
      if left_boxed {
        emit_unbox_scalar_if_tag(ctx, a, "bool", false);
      }
      if right_boxed {
        emit_unbox_scalar_if_tag(ctx, b, "bool", false);
      }
    }
    _ => {}
  }
}

pub(super) fn emit_normalize_proven_number_pair(ctx: &mut WasmGenCtx, left_expr: &Calcit, right_expr: &Calcit, a: u32, b: u32) {
  let left_ev = infer_wasm_evidence(ctx, left_expr);
  let right_ev = infer_wasm_evidence(ctx, right_expr);
  if expr_may_hold_boxed_scalar(ctx, left_expr, &left_ev) {
    emit_unbox_scalar_if_tag(ctx, a, "number", false);
  }
  if expr_may_hold_boxed_scalar(ctx, right_expr, &right_ev) {
    emit_unbox_scalar_if_tag(ctx, b, "number", false);
  }
}

pub(super) fn is_proven_number_pair(ctx: &WasmGenCtx, left_expr: &Calcit, right_expr: &Calcit) -> bool {
  let is_proven_num = |expr: &Calcit| {
    let ev = infer_wasm_evidence(ctx, expr);
    let ty = expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation));
    ev.storage != OpenStorage::Boxed && proven_scalar_kind(&ty) == Some("number")
  };
  is_proven_num(left_expr) && is_proven_num(right_expr)
}

/// Emits an i32 local that is 1 when the f64 value is a live string heap
/// pointer: a heap value (see `emit_is_heap_value`) carrying the string tag.
pub(super) fn emit_is_string(ctx: &mut WasmGenCtx, value: u32) -> Result<u32, String> {
  ctx.tag_index.get("string").ok_or("string tag not found")?;
  Ok(emit_has_heap_tag(ctx, value, "string"))
}

/// Emit `=` with string content equality support.
///
/// Semantics:
/// - Fast path: `a == b` on raw f64 representation.
/// - If not equal and both look like heap strings, compare by `__rt_str_compare`.
/// - Otherwise false.
pub(super) fn proven_disjoint_value_kind(annotation: &CalcitTypeAnnotation) -> Option<&'static str> {
  if let Some(scalar) = proven_scalar_kind(annotation) {
    return Some(scalar);
  }
  match annotation {
    CalcitTypeAnnotation::Ref(_, _) => Some("ref"),
    CalcitTypeAnnotation::String => Some("string"),
    CalcitTypeAnnotation::Buffer => Some("buffer"),
    CalcitTypeAnnotation::Any => Some("any-box"),
    CalcitTypeAnnotation::Symbol => Some("symbol"),
    CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) => Some("list"),
    CalcitTypeAnnotation::Set(_) => Some("set"),
    CalcitTypeAnnotation::Map(_, _) => Some("map"),
    CalcitTypeAnnotation::Struct(_, _) | CalcitTypeAnnotation::StructValue(_) => Some("struct"),
    CalcitTypeAnnotation::StructDef(_) => Some("struct-def"),
    CalcitTypeAnnotation::Enum(_, _) | CalcitTypeAnnotation::EnumValue(_) | CalcitTypeAnnotation::AnonymousEnum => Some("enum"),
    CalcitTypeAnnotation::EnumDef(_) => Some("enum-def"),
    CalcitTypeAnnotation::Custom(value) if matches!(value.as_ref(), Calcit::Tag(tag) if tag.ref_str() == "struct-def") => {
      Some("struct-def")
    }
    CalcitTypeAnnotation::Custom(value) if matches!(value.as_ref(), Calcit::Tag(tag) if tag.ref_str() == "enum-def") => {
      Some("enum-def")
    }
    CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => Some("fn"),
    CalcitTypeAnnotation::DynTrait(_) => Some("dyn-trait"),
    CalcitTypeAnnotation::TypeRef(_, _) => {
      if annotation.resolve_to_struct().is_some() {
        Some("struct")
      } else if annotation.resolve_to_enum().is_some() {
        Some("enum")
      } else if annotation.resolve_to_nonoptional_fn().is_some() {
        Some("fn")
      } else {
        None
      }
    }
    _ => None,
  }
}

pub(super) fn is_nullable_nonzero_equality_pair(left: &CalcitTypeAnnotation, right: &CalcitTypeAnnotation) -> bool {
  match (left, right) {
    (CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred), other)
    | (other, CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred)) => {
      let inner = CalcitTypeAnnotation::expand_schema_alias(inner);
      if !wasm_non_nil_value_is_nonzero(&inner) {
        return false;
      }
      match other {
        CalcitTypeAnnotation::Nil => true,
        CalcitTypeAnnotation::Nullable(other_inner, NullableOrigin::Inferred) => {
          let other_inner = CalcitTypeAnnotation::expand_schema_alias(other_inner);
          wasm_non_nil_value_is_nonzero(&other_inner)
            && proven_disjoint_value_kind(&inner).is_some()
            && proven_disjoint_value_kind(&inner) == proven_disjoint_value_kind(&other_inner)
        }
        _ => proven_disjoint_value_kind(&inner).is_some() && proven_disjoint_value_kind(&inner) == proven_disjoint_value_kind(other),
      }
    }
    _ => false,
  }
}

pub(super) fn resolve_match_payload_type(binding: &Calcit, sub_pt: Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let sub_ty = expand_wasm_value_type(&sub_pt);
  match binding {
    Calcit::Local(local) => {
      let local_ty = expand_wasm_value_type(&local.type_info);
      if !nil_type_evidence_is_open(&local_ty)
        && !matches!(
          local_ty.as_ref(),
          CalcitTypeAnnotation::Nullable(_, _) | CalcitTypeAnnotation::Custom(_) | CalcitTypeAnnotation::Never
        )
        && matches!(
          sub_ty.as_ref(),
          CalcitTypeAnnotation::TypeRef(..) | CalcitTypeAnnotation::Custom(_) | CalcitTypeAnnotation::Dynamic
        )
      {
        local.type_info.clone()
      } else {
        sub_pt
      }
    }
    _ => sub_pt,
  }
}

pub(super) fn expand_wasm_value_type(ty: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  CalcitTypeAnnotation::expand_value_type_aliases(ty)
}

pub(super) fn extract_fixed_list_slot_types(
  ctx: &WasmGenCtx,
  expr: &Calcit,
  ty: &Arc<CalcitTypeAnnotation>,
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if let CalcitTypeAnnotation::Tuple(slots) = ty.as_ref() {
    return Some(slots.iter().map(expand_wasm_value_type).collect());
  }
  if let Calcit::List(items) = expr
    && matches!(items.first(), Some(Calcit::Proc(CalcitProc::List)))
  {
    return Some(
      items
        .iter()
        .skip(1)
        .map(|item| {
          let ev = infer_wasm_evidence(ctx, item);
          expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation))
        })
        .collect(),
    );
  }
  None
}

pub(super) fn fixed_list_slots_are_statically_disjoint(
  left_slots: &[Arc<CalcitTypeAnnotation>],
  right_slots: &[Arc<CalcitTypeAnnotation>],
  depth: usize,
) -> bool {
  if depth >= 32 {
    return false;
  }
  if left_slots.len() != right_slots.len() {
    return true;
  }
  left_slots.iter().zip(right_slots.iter()).any(|(l, r)| {
    if let (Some(lk), Some(rk)) = (proven_disjoint_value_kind(l), proven_disjoint_value_kind(r))
      && lk != rk
    {
      return true;
    }
    if let (CalcitTypeAnnotation::Tuple(ls), CalcitTypeAnnotation::Tuple(rs)) = (l.as_ref(), r.as_ref()) {
      return fixed_list_slots_are_statically_disjoint(ls, rs, depth + 1);
    }
    false
  })
}

pub(super) fn is_safe_heap_type_against_open_dynamic(annotation: &Arc<CalcitTypeAnnotation>, depth: usize) -> bool {
  let mut visited = HashSet::new();
  is_safe_heap_type_against_open_dynamic_inner(annotation, depth, &mut visited)
}

pub(super) fn is_safe_heap_type_against_open_dynamic_inner(
  annotation: &Arc<CalcitTypeAnnotation>,
  depth: usize,
  visited: &mut HashSet<String>,
) -> bool {
  if depth >= 32 {
    return false;
  }
  let expanded = expand_wasm_value_type(annotation);
  match expanded.as_ref() {
    CalcitTypeAnnotation::Never | CalcitTypeAnnotation::String | CalcitTypeAnnotation::Buffer | CalcitTypeAnnotation::Any => true,
    CalcitTypeAnnotation::Struct(_, _)
    | CalcitTypeAnnotation::StructValue(_)
    | CalcitTypeAnnotation::Enum(_, _)
    | CalcitTypeAnnotation::EnumValue(_)
    | CalcitTypeAnnotation::TypeRef(_, _) => {
      if let Some(def) = expanded.resolve_to_struct() {
        if def.generics.is_empty() {
          def
            .field_types
            .iter()
            .all(|field| !sets::set_comparison_can_erase_kind(field, field, depth + 1))
        } else {
          resolved_struct_fields_for_annotation(&expanded).is_some_and(|fields| {
            fields
              .iter()
              .all(|(_, ty)| is_safe_heap_type_against_open_dynamic_inner(ty, depth + 1, visited))
          })
        }
      } else if let Some(def) = expanded.resolve_to_enum() {
        if def.generics().is_empty() {
          def.variants().iter().all(|variant| {
            variant
              .payload_types()
              .iter()
              .all(|payload| !sets::set_comparison_can_erase_kind(payload, payload, depth + 1))
          })
        } else {
          let type_args: &[Arc<CalcitTypeAnnotation>] = match expanded.as_ref() {
            CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => args.as_slice(),
            _ => &[],
          };
          if type_args.len() != def.generics().len() {
            return false;
          }
          let bindings: TypeBindings = def.generics().iter().cloned().zip(type_args.iter().cloned()).collect();
          def.variants().iter().all(|variant| {
            variant.payload_types().iter().all(|payload| {
              let substituted = expand_wasm_value_type(&payload.substitute_type_vars(&bindings));
              is_safe_heap_type_against_open_dynamic_inner(&substituted, depth + 1, visited)
            })
          })
        }
      } else if let Some(union_def) = expanded.resolve_to_union() {
        let key = union_def
          .definition_ref()
          .map(|r| r.to_string())
          .unwrap_or_else(|| union_def.name.ref_str().to_owned());
        if !visited.insert(key.clone()) {
          return true;
        }
        let ok = union_def.checked_members().is_ok_and(|members| {
          members
            .iter()
            .all(|member| is_safe_heap_type_against_open_dynamic_inner(&member.annotation, depth + 1, visited))
        });
        visited.remove(&key);
        ok
      } else {
        false
      }
    }
    CalcitTypeAnnotation::List(inner) | CalcitTypeAnnotation::Set(inner) => {
      is_safe_heap_type_against_open_dynamic_inner(inner, depth + 1, visited)
    }
    CalcitTypeAnnotation::Tuple(slots) => slots
      .iter()
      .all(|slot| is_safe_heap_type_against_open_dynamic_inner(slot, depth + 1, visited)),
    CalcitTypeAnnotation::Map(key, value) => {
      is_safe_heap_type_against_open_dynamic_inner(key, depth + 1, visited)
        && is_safe_heap_type_against_open_dynamic_inner(value, depth + 1, visited)
    }
    _ => false,
  }
}

pub(super) fn list_element_types_have_scalar_collision(
  left: &Arc<CalcitTypeAnnotation>,
  right: &Arc<CalcitTypeAnnotation>,
  depth: usize,
) -> bool {
  use CalcitTypeAnnotation as T;

  if depth >= 32 {
    return false;
  }
  let left = expand_wasm_value_type(left);
  let right = expand_wasm_value_type(right);
  if matches!(left.as_ref(), T::Never) || matches!(right.as_ref(), T::Never) {
    return false;
  }
  if (nil_type_evidence_is_open(&left) && !is_safe_heap_type_against_open_dynamic(&right, depth + 1))
    || (nil_type_evidence_is_open(&right) && !is_safe_heap_type_against_open_dynamic(&left, depth + 1))
  {
    return true;
  }
  if let (Some(l), Some(r)) = (proven_scalar_kind(&left), proven_scalar_kind(&right)) {
    return l != r && !matches!((l, r), ("tag", "nil" | "unit") | ("nil" | "unit", "tag"));
  }
  let cmp = |a: &Arc<T>, b: &Arc<T>| list_element_types_have_scalar_collision(a, b, depth + 1);
  match (left.as_ref(), right.as_ref()) {
    (T::Nullable(inner, NullableOrigin::Inferred), _) => cmp(inner, &right) || cmp(&Arc::new(T::Nil), &right),
    (_, T::Nullable(inner, NullableOrigin::Inferred)) => cmp(&left, inner) || cmp(&left, &Arc::new(T::Nil)),
    _ if (left.resolve_to_union().is_some() || right.resolve_to_union().is_some())
      && !nil_type_evidence_is_open(&left)
      && !nil_type_evidence_is_open(&right) =>
    {
      sets::set_comparison_can_erase_kind(&left, &right, depth)
    }
    (T::List(l), T::List(r)) | (T::Set(l), T::Set(r)) => cmp(l, r),
    (T::Tuple(ls), T::Tuple(rs)) => ls.len() == rs.len() && ls.iter().zip(rs.iter()).any(|(l, r)| cmp(l, r)),
    (T::List(m), T::Tuple(slots)) | (T::Tuple(slots), T::List(m)) => slots.iter().any(|slot| cmp(m, slot)),
    (T::Map(lk, lv), T::Map(rk, rv)) => cmp(lk, rk) || cmp(lv, rv),
    _ => false,
  }
}

pub(super) fn concrete_types_have_scalar_collision(
  left: &Arc<CalcitTypeAnnotation>,
  right: &Arc<CalcitTypeAnnotation>,
  depth: usize,
) -> bool {
  let mut visited = HashSet::new();
  concrete_types_have_scalar_collision_inner(left, right, depth, &mut visited)
}

pub(super) fn concrete_types_have_scalar_collision_inner(
  left: &Arc<CalcitTypeAnnotation>,
  right: &Arc<CalcitTypeAnnotation>,
  depth: usize,
  visited: &mut HashSet<(String, String)>,
) -> bool {
  use CalcitTypeAnnotation as T;

  if depth >= 32 {
    return false;
  }
  let left = expand_wasm_value_type(left);
  let right = expand_wasm_value_type(right);
  if matches!(left.as_ref(), T::Never) || matches!(right.as_ref(), T::Never) {
    return false;
  }
  if let (Some(l), Some(r)) = (proven_scalar_kind(&left), proven_scalar_kind(&right)) {
    return l != r && !matches!((l, r), ("tag", "nil" | "unit") | ("nil" | "unit", "tag"));
  }
  if left.resolve_to_union().is_some() || right.resolve_to_union().is_some() {
    return sets::set_comparison_can_erase_kind(&left, &right, depth);
  }
  if let (Some(ld), Some(rd)) = (left.resolve_to_enum(), right.resolve_to_enum()) {
    if enum_identity_tag(&ld) != enum_identity_tag(&rd) {
      return false;
    }
    fn extract_args(ty: &CalcitTypeAnnotation) -> &[Arc<CalcitTypeAnnotation>] {
      match ty {
        T::Enum(_, args) | T::TypeRef(_, args) => args.as_slice(),
        _ => &[],
      }
    }
    let key = (
      sets::nominal_cycle_key(&left, ld.definition_ref().map(AsRef::as_ref), ld.name().ref_str()),
      sets::nominal_cycle_key(&right, rd.definition_ref().map(AsRef::as_ref), rd.name().ref_str()),
    );
    if !visited.insert(key.clone()) {
      return false;
    }
    let l_bindings: TypeBindings = ld.generics().iter().cloned().zip(extract_args(&left).iter().cloned()).collect();
    let r_bindings: TypeBindings = rd.generics().iter().cloned().zip(extract_args(&right).iter().cloned()).collect();
    let has_collision = ld.variants().iter().zip(rd.variants().iter()).any(|(lv, rv)| {
      lv.tag == rv.tag
        && lv.payload_types().len() == rv.payload_types().len()
        && lv.payload_types().iter().zip(rv.payload_types().iter()).any(|(lp, rp)| {
          let l_sub = expand_wasm_value_type(&lp.substitute_type_vars(&l_bindings));
          let r_sub = expand_wasm_value_type(&rp.substitute_type_vars(&r_bindings));
          concrete_types_have_scalar_collision_inner(&l_sub, &r_sub, depth + 1, visited)
        })
    });
    visited.remove(&key);
    return has_collision;
  }
  match (left.as_ref(), right.as_ref()) {
    (T::Nullable(inner, NullableOrigin::Inferred), _) => {
      concrete_types_have_scalar_collision_inner(inner, &right, depth + 1, visited)
        || concrete_types_have_scalar_collision_inner(&Arc::new(T::Nil), &right, depth + 1, visited)
    }
    (_, T::Nullable(inner, NullableOrigin::Inferred)) => {
      concrete_types_have_scalar_collision_inner(&left, inner, depth + 1, visited)
        || concrete_types_have_scalar_collision_inner(&left, &Arc::new(T::Nil), depth + 1, visited)
    }
    (T::List(l), T::List(r)) | (T::Set(l), T::Set(r)) => concrete_types_have_scalar_collision_inner(l, r, depth + 1, visited),
    (T::Tuple(ls), T::Tuple(rs)) => {
      ls.len() == rs.len()
        && ls
          .iter()
          .zip(rs.iter())
          .any(|(l, r)| concrete_types_have_scalar_collision_inner(l, r, depth + 1, visited))
    }
    (T::List(m), T::Tuple(slots)) | (T::Tuple(slots), T::List(m)) => slots
      .iter()
      .any(|slot| concrete_types_have_scalar_collision_inner(m, slot, depth + 1, visited)),
    (T::Map(lk, lv), T::Map(rk, rv)) => {
      concrete_types_have_scalar_collision_inner(lk, rk, depth + 1, visited)
        || concrete_types_have_scalar_collision_inner(lv, rv, depth + 1, visited)
    }
    _ => false,
  }
}

/// Resolve a compile-time Number literal, unwrapping immutable locals and
/// identity-preserving `assert-type` / `unsafe-coerce` wrappers.
pub(super) fn resolve_known_number_literal(ctx: &WasmGenCtx, expr: &Calcit) -> Option<f64> {
  match expr {
    Calcit::Number(n) => Some(*n),
    Calcit::Local(local) => ctx
      .locals
      .get(local.sym.as_ref())
      .and_then(|index| ctx.local_number_literals.get(index))
      .copied(),
    Calcit::Symbol { sym, .. } if ctx.locals.contains_key(sym.as_ref()) => ctx
      .locals
      .get(sym.as_ref())
      .and_then(|index| ctx.local_number_literals.get(index))
      .copied(),
    Calcit::List(items) if items.len() == 3 => match items.first() {
      Some(Calcit::Syntax(CalcitSyntax::AssertType, _)) => resolve_known_number_literal(ctx, &items[1]),
      Some(Calcit::Syntax(CalcitSyntax::UnsafeCoerce, _))
        if matches!(
          CalcitTypeAnnotation::parse_type_annotation_form(&items[2]).as_ref(),
          CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)
        ) =>
      {
        resolve_known_number_literal(ctx, &items[1])
      }
      _ => None,
    },
    _ => None,
  }
}

/// A compile-time Number literal that cannot collide with either raw `nil`
/// (`0.0`) or a heap-boxed `nil` pointer in `[HEAP_BASE + 8, u32::MAX]`.
pub(super) fn is_non_nil_colliding_number_literal(ctx: &WasmGenCtx, expr: &Calcit) -> bool {
  resolve_known_number_literal(ctx, expr)
    .is_some_and(|n| n != 0.0 && (!n.is_finite() || n.fract() != 0.0 || n < (HEAP_BASE + 8) as f64 || n > u32::MAX as f64))
}

pub(super) enum MapValueShape {
  Fields(std::collections::BTreeMap<String, Arc<CalcitTypeAnnotation>>),
  Uniform(Arc<CalcitTypeAnnotation>),
}

impl MapValueShape {
  fn from_evidence(ev: &WasmTypeEvidence) -> Self {
    let hint_or_ann = ev
      .codec_hint
      .as_ref()
      .map(expand_wasm_value_type)
      .unwrap_or_else(|| expand_wasm_value_type(&ev.annotation));
    if let CalcitTypeAnnotation::Map(k, v) = hint_or_ann.as_ref()
      && matches!(k.as_ref(), CalcitTypeAnnotation::StructValue(_))
      && let Some(def) = v.resolve_to_struct()
    {
      let type_args: &[Arc<CalcitTypeAnnotation>] = match v.as_ref() {
        CalcitTypeAnnotation::Struct(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => args.as_slice(),
        _ => &[],
      };
      let bindings: TypeBindings = def.generics.iter().cloned().zip(type_args.iter().cloned()).collect();
      let unwrap_option = def.name.ref_str() != "__wasm_literal_map__";
      let mut fields = std::collections::BTreeMap::new();
      for (name, field_ty) in def.fields.iter().zip(def.field_types.iter()) {
        let mut resolved = expand_wasm_value_type(&field_ty.substitute_type_vars(&bindings));
        if unwrap_option
          && resolved.resolve_to_enum().is_some_and(|e| e.name().ref_str() == "Option")
          && let CalcitTypeAnnotation::Enum(_, opt_args) | CalcitTypeAnnotation::TypeRef(_, opt_args) = resolved.as_ref()
          && opt_args.len() == 1
        {
          let inner = expand_wasm_value_type(&opt_args[0]);
          if !inner.resolve_to_enum().is_some_and(|e| e.name().ref_str() == "Option") {
            resolved = inner;
          }
        }
        fields.insert(name.ref_str().to_owned(), resolved);
      }
      return Self::Fields(fields);
    }
    match expand_wasm_value_type(&ev.annotation).as_ref() {
      CalcitTypeAnnotation::Map(_, val_ty) => Self::Uniform(val_ty.clone()),
      _ => Self::Uniform(DYNAMIC_TYPE.clone()),
    }
  }
}

fn is_uniform_boxed_list_storage(storage: &OpenStorage) -> bool {
  matches!(storage, OpenStorage::Boxed) || matches!(storage, OpenStorage::ListOf(inner) if is_uniform_boxed_list_storage(inner))
}

fn storage_is_open_boxed(ev: &WasmTypeEvidence) -> bool {
  is_uniform_boxed_list_storage(&ev.storage)
}

fn list_is_strict_safe_for_equality(ev: &WasmTypeEvidence) -> bool {
  storage_is_open_boxed(ev) || ev.strict_safe_list_header
}

fn map_value_storage_is_open_boxed(ev: &WasmTypeEvidence) -> bool {
  matches!(&ev.storage, OpenStorage::Boxed) || ev.storage.map_has_boxed_values()
}

pub(super) fn slot_types_mixed_or_open(types: &[&Arc<CalcitTypeAnnotation>]) -> bool {
  if types.iter().any(|ty| list_element_types_have_scalar_collision(ty, ty, 0)) {
    return true;
  }
  if types.len() <= 1 {
    return false;
  }
  let mut has_pure_scalar = false;
  let mut scalar_kind: Option<&'static str> = None;
  let mut has_heap_ptr = false;
  for ty in types {
    let expanded = expand_wasm_value_type(ty);
    if let Some(kind) = proven_scalar_kind(&expanded) {
      let norm = if matches!(kind, "tag" | "nil" | "unit") { "tag_nil" } else { kind };
      has_pure_scalar = true;
      if let Some(prev) = scalar_kind
        && prev != norm
      {
        return true;
      }
      scalar_kind = Some(norm);
    } else if matches!(
      expanded.as_ref(),
      CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred)
        if matches!(expand_wasm_value_type(inner).as_ref(), CalcitTypeAnnotation::Tag)
    ) {
      has_pure_scalar = true;
      if let Some(prev) = scalar_kind
        && prev != "tag_nil"
      {
        return true;
      }
      scalar_kind = Some("tag_nil");
    } else if ContainerSlotKind::from_type_annotation(&expanded) == ContainerSlotKind::ExactHeapPtr {
      has_heap_ptr = true;
    } else {
      return true;
    }
    if has_pure_scalar && has_heap_ptr {
      return true;
    }
  }
  false
}

fn map_value_shape_mixed_or_open(ev: &WasmTypeEvidence) -> bool {
  if map_value_storage_is_open_boxed(ev) {
    return false;
  }
  if let Some(fields) = &ev.literal_fields {
    let types = fields.values().map(|f| &f.ty).collect::<Vec<_>>();
    return slot_types_mixed_or_open(&types);
  }
  match MapValueShape::from_evidence(ev) {
    MapValueShape::Fields(fm) => {
      let types = fm.values().collect::<Vec<_>>();
      slot_types_mixed_or_open(&types)
    }
    MapValueShape::Uniform(u) => {
      list_element_types_have_scalar_collision(&u, &u, 0)
        || (u.resolve_to_union().is_some()
          && ContainerSlotKind::from_type_annotation(&u) == ContainerSlotKind::DynamicBoxed
          && super::elem_needs_recursive_boxing(&u))
    }
  }
}

fn list_evidence_mixed_or_open(ev: &WasmTypeEvidence, ty: &Arc<CalcitTypeAnnotation>) -> bool {
  if list_is_strict_safe_for_equality(ev) {
    return false;
  }
  if let Some(elems) = collect_list_equality_element_types(ev, ty) {
    let refs = elems.iter().collect::<Vec<_>>();
    return slot_types_mixed_or_open(&refs);
  }
  if list_element_types_have_scalar_collision(ty, ty, 0) {
    return true;
  }
  let expanded = expand_wasm_value_type(ty);
  matches!(
    expanded.as_ref(),
    CalcitTypeAnnotation::List(elem)
      if expand_wasm_value_type(elem).resolve_to_union().is_some()
        && ContainerSlotKind::from_type_annotation(elem) == ContainerSlotKind::DynamicBoxed
        && super::elem_needs_recursive_boxing(elem)
  )
}

fn enum_payloads_boxed_or_safe_inner(ty: &Arc<CalcitTypeAnnotation>, depth: usize, visited: &mut HashSet<String>) -> bool {
  if depth >= 32 {
    return false;
  }
  let expanded = expand_wasm_value_type(ty);
  if is_safe_heap_type_against_open_dynamic_inner(&expanded, depth + 1, visited) {
    return true;
  }
  let Some(def) = expanded.resolve_to_enum() else {
    return false;
  };
  let key = sets::nominal_cycle_key(&expanded, def.definition_ref().map(AsRef::as_ref), def.name().ref_str());
  if !visited.insert(key.clone()) {
    return true;
  }
  let args: &[Arc<CalcitTypeAnnotation>] = match expanded.as_ref() {
    CalcitTypeAnnotation::Enum(_, args) | CalcitTypeAnnotation::TypeRef(_, args) => args.as_slice(),
    _ => &[],
  };
  let ok = args.len() == def.generics().len() && {
    let bindings: TypeBindings = def.generics().iter().cloned().zip(args.iter().cloned()).collect();
    def.variants().iter().all(|variant| {
      variant.payload_types().iter().all(|declared_payload| {
        if matches!(expand_wasm_value_type(declared_payload).as_ref(), CalcitTypeAnnotation::Dynamic) {
          // Nominal Dynamic enum slots are boxed by constructors.
          return true;
        }
        let substituted = expand_wasm_value_type(&declared_payload.substitute_type_vars(&bindings));
        match substituted.as_ref() {
          CalcitTypeAnnotation::List(elem) | CalcitTypeAnnotation::Set(elem) => {
            !type_evidence::contains_open_dynamic(elem) && !list_element_types_have_scalar_collision(elem, elem, depth + 1)
              || matches!(expand_wasm_value_type(elem).as_ref(), CalcitTypeAnnotation::Dynamic)
              || enum_payloads_boxed_or_safe_inner(elem, depth + 1, visited)
          }
          CalcitTypeAnnotation::Map(k, v) => {
            let mut safe_slot = |slot: &Arc<CalcitTypeAnnotation>| {
              (!type_evidence::contains_open_dynamic(slot) && !list_element_types_have_scalar_collision(slot, slot, depth + 1))
                || matches!(expand_wasm_value_type(slot).as_ref(), CalcitTypeAnnotation::Dynamic)
                || enum_payloads_boxed_or_safe_inner(slot, depth + 1, visited)
            };
            safe_slot(k) && safe_slot(v)
          }
          _ if substituted.resolve_to_enum().is_some() => enum_payloads_boxed_or_safe_inner(&substituted, depth + 1, visited),
          _ => {
            !type_evidence::contains_open_dynamic(&substituted)
              && !concrete_types_have_scalar_collision(&substituted, &substituted, depth + 1)
          }
        }
      })
    })
  };
  visited.remove(&key);
  ok
}

fn operand_safe_against_open_boxed(ev: &WasmTypeEvidence, ty: &Arc<CalcitTypeAnnotation>) -> bool {
  if ev.storage == OpenStorage::Boxed {
    return true;
  }
  let expanded = expand_wasm_value_type(ty);
  if is_safe_heap_type_against_open_dynamic(&expanded, 0) {
    return true;
  }
  if proven_scalar_kind(&expanded).is_some()
    || matches!(
      expanded.as_ref(),
      CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred)
        if matches!(expand_wasm_value_type(inner).as_ref(), CalcitTypeAnnotation::Tag)
    )
  {
    return true;
  }
  match expanded.as_ref() {
    CalcitTypeAnnotation::Map(k, _) => {
      let keys_ok = storage_is_open_boxed(ev)
        || ev.set_member_types.as_ref().is_some_and(|members| {
          let refs = members.iter().collect::<Vec<_>>();
          !slot_types_mixed_or_open(&refs)
        })
        || !list_element_types_have_scalar_collision(k, k, 0);
      keys_ok && !map_value_shape_mixed_or_open(ev)
    }
    CalcitTypeAnnotation::Set(elem) => {
      sets::set_evidence_is_open_boxed(ev)
        || ev.set_member_types.as_ref().is_some_and(|members| {
          let refs = members.iter().collect::<Vec<_>>();
          !slot_types_mixed_or_open(&refs)
        })
        || !list_element_types_have_scalar_collision(elem, elem, 0)
    }
    CalcitTypeAnnotation::List(_) | CalcitTypeAnnotation::Tuple(_) => !list_evidence_mixed_or_open(ev, &expanded),
    CalcitTypeAnnotation::AnonymousEnum => ev.enum_slots.as_ref().is_none_or(|shape| {
      shape.fixed_slots().is_none_or(|slots| {
        slots.iter().skip(1).all(|slot| {
          slot.boxed_by_constructor
            || slot.aggregate_storage == OpenStorage::Boxed
            || !concrete_types_have_scalar_collision(&slot.ty, &slot.ty, 1)
        })
      })
    }),
    _ if expanded.resolve_to_enum().is_some() => {
      let mut visited = HashSet::new();
      enum_payloads_boxed_or_safe_inner(&expanded, 0, &mut visited)
    }
    _ => false,
  }
}

pub(super) fn map_value_types_have_scalar_collision(left_ev: &WasmTypeEvidence, right_ev: &WasmTypeEvidence) -> bool {
  let left_boxed = map_value_storage_is_open_boxed(left_ev);
  let right_boxed = map_value_storage_is_open_boxed(right_ev);
  if left_boxed && right_boxed {
    return false;
  }
  if left_boxed {
    return map_value_shape_mixed_or_open(right_ev);
  }
  if right_boxed {
    return map_value_shape_mixed_or_open(left_ev);
  }
  if let (Some(left), Some(right)) = (&left_ev.literal_fields, &right_ev.literal_fields) {
    return left.iter().any(|(name, left)| {
      right
        .get(name)
        .is_some_and(|right| list_element_types_have_scalar_collision(&left.ty, &right.ty, 0))
    });
  }
  let left = MapValueShape::from_evidence(left_ev);
  let right = MapValueShape::from_evidence(right_ev);
  match (left, right) {
    (MapValueShape::Fields(lm), MapValueShape::Fields(rm)) => lm
      .iter()
      .any(|(k, lv)| rm.get(k).is_some_and(|rv| list_element_types_have_scalar_collision(lv, rv, 0))),
    (MapValueShape::Fields(fm), MapValueShape::Uniform(u)) | (MapValueShape::Uniform(u), MapValueShape::Fields(fm)) => {
      fm.values().any(|fv| list_element_types_have_scalar_collision(fv, &u, 0))
    }
    (MapValueShape::Uniform(lv), MapValueShape::Uniform(rv)) => list_element_types_have_scalar_collision(&lv, &rv, 0),
  }
}

pub(super) fn collect_list_equality_element_types(
  ev: &WasmTypeEvidence,
  ty: &Arc<CalcitTypeAnnotation>,
) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  if let Some(elems) = &ev.list_element_types {
    return Some(elems.clone());
  }
  match expand_wasm_value_type(ty).as_ref() {
    CalcitTypeAnnotation::List(inner) => Some(vec![inner.clone()]),
    CalcitTypeAnnotation::Tuple(slots) => Some(slots.as_ref().clone()),
    _ => None,
  }
}

pub(super) fn list_evidence_has_scalar_collision(
  left_ev: &WasmTypeEvidence,
  left_type: &Arc<CalcitTypeAnnotation>,
  right_ev: &WasmTypeEvidence,
  right_type: &Arc<CalcitTypeAnnotation>,
) -> bool {
  let left_boxed = list_is_strict_safe_for_equality(left_ev);
  let right_boxed = list_is_strict_safe_for_equality(right_ev);
  if left_boxed && right_boxed {
    return false;
  }
  if left_boxed {
    return list_evidence_mixed_or_open(right_ev, right_type);
  }
  if right_boxed {
    return list_evidence_mixed_or_open(left_ev, left_type);
  }
  if left_ev.list_element_types.is_none() && right_ev.list_element_types.is_none() {
    return list_element_types_have_scalar_collision(left_type, right_type, 0);
  }
  let (Some(left_elems), Some(right_elems)) = (
    collect_list_equality_element_types(left_ev, left_type),
    collect_list_equality_element_types(right_ev, right_type),
  ) else {
    return list_element_types_have_scalar_collision(left_type, right_type, 0);
  };
  left_elems
    .iter()
    .any(|l| right_elems.iter().any(|r| list_element_types_have_scalar_collision(l, r, 0)))
}

pub(super) fn type_contains_union(ty: &CalcitTypeAnnotation) -> bool {
  if ty.resolve_to_union().is_some() {
    return true;
  }
  matches!(
    ty,
    CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred)
      if expand_wasm_value_type(inner).resolve_to_union().is_some()
  )
}

pub(super) fn expand_closed_union_members(ty: &Arc<CalcitTypeAnnotation>) -> Option<Vec<Arc<CalcitTypeAnnotation>>> {
  let expanded = expand_wasm_value_type(ty);
  match expanded.as_ref() {
    CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred) => {
      let mut members = expand_closed_union_members(inner)?;
      members.push(Arc::new(CalcitTypeAnnotation::Nil));
      Some(members)
    }
    _ if let Some(union_def) = expanded.resolve_to_union() => union_def
      .checked_members()
      .ok()
      .map(|members| members.into_iter().map(|m| expand_wasm_value_type(&m.annotation)).collect()),
    _ => Some(vec![expanded]),
  }
}

fn is_boxable_scalar_type(ty: &Arc<CalcitTypeAnnotation>) -> bool {
  proven_scalar_kind(ty).is_some() || heap::ScalarKindTag::from_type_annotation(ty) == heap::ScalarKindTag::NilOrTag
}

fn is_boxable_scalar_for_boxed_comparison(ctx: &WasmGenCtx, expr: &Calcit, ev: &WasmTypeEvidence) -> bool {
  if super::storage_already_boxed_for_boxed_slot(&ev.storage) {
    return false;
  }
  let ty = expand_wasm_value_type(ev.scalar_origin.as_ref().unwrap_or(&ev.annotation));
  is_boxable_scalar_type(&ty) && super::expr_and_evidence_boxable_as_boxed(ctx, expr, ev)
}

fn equality_boxed_operand_coercions_for_evidences(
  ctx: &WasmGenCtx,
  left_expr: &Calcit,
  left_ev: &WasmTypeEvidence,
  left_forced_boxed: bool,
  right_expr: &Calcit,
  right_ev: &WasmTypeEvidence,
  right_forced_boxed: bool,
) -> (Option<OpenStorage>, Option<OpenStorage>) {
  let left_type = expand_wasm_value_type(left_ev.scalar_origin.as_ref().unwrap_or(&left_ev.annotation));
  let right_type = expand_wasm_value_type(right_ev.scalar_origin.as_ref().unwrap_or(&right_ev.annotation));
  if let (Some(left_kind), Some(right_kind)) = (proven_disjoint_value_kind(&left_type), proven_disjoint_value_kind(&right_type)) {
    if left_kind != right_kind {
      return (None, None);
    }
    if left_kind == "map" && map_value_types_have_scalar_collision(left_ev, right_ev) {
      let lb = map_value_storage_is_open_boxed(left_ev);
      let rb = map_value_storage_is_open_boxed(right_ev);
      if lb && !rb && super::expr_and_evidence_boxable_as_boxed(ctx, right_expr, right_ev) {
        return (None, Some(OpenStorage::MapValues(Box::new(OpenStorage::Boxed))));
      }
      if rb && !lb && super::expr_and_evidence_boxable_as_boxed(ctx, left_expr, left_ev) {
        return (Some(OpenStorage::MapValues(Box::new(OpenStorage::Boxed))), None);
      }
    } else if left_kind == "list" && list_evidence_has_scalar_collision(left_ev, &left_type, right_ev, &right_type) {
      let lb = list_is_strict_safe_for_equality(left_ev);
      let rb = list_is_strict_safe_for_equality(right_ev);
      if lb && !rb && super::expr_and_evidence_boxable_as_boxed(ctx, right_expr, right_ev) {
        return (None, Some(OpenStorage::ListOf(Box::new(OpenStorage::Boxed))));
      }
      if rb && !lb && super::expr_and_evidence_boxable_as_boxed(ctx, left_expr, left_ev) {
        return (Some(OpenStorage::ListOf(Box::new(OpenStorage::Boxed))), None);
      }
    }
    if !left_forced_boxed && !right_forced_boxed && left_ev.storage != OpenStorage::Boxed && right_ev.storage != OpenStorage::Boxed {
      return (None, None);
    }
  }
  let right_open_boxed = right_ev.storage == OpenStorage::Boxed;
  let left_open_boxed = left_ev.storage == OpenStorage::Boxed;
  let left_coerce = (right_open_boxed
    && !super::storage_already_boxed_for_boxed_slot(&left_ev.storage)
    && (is_boxable_scalar_type(&left_type)
      || matches!(left_type.as_ref(), CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::Map(_, _))
      || (left_type.resolve_to_union().is_some() && super::type_is_boxable_closed(&left_type)))
    && super::expr_and_evidence_boxable_as_boxed(ctx, left_expr, left_ev))
  .then_some(OpenStorage::Boxed);
  let right_coerce = (left_open_boxed
    && !super::storage_already_boxed_for_boxed_slot(&right_ev.storage)
    && (is_boxable_scalar_type(&right_type)
      || matches!(
        right_type.as_ref(),
        CalcitTypeAnnotation::Tuple(_) | CalcitTypeAnnotation::Map(_, _)
      )
      || (right_type.resolve_to_union().is_some() && super::type_is_boxable_closed(&right_type)))
    && super::expr_and_evidence_boxable_as_boxed(ctx, right_expr, right_ev))
  .then_some(OpenStorage::Boxed);
  (left_coerce, right_coerce)
}

fn equality_boxed_operand_coercions(
  ctx: &WasmGenCtx,
  left_expr: &Calcit,
  right_expr: &Calcit,
) -> (Option<OpenStorage>, Option<OpenStorage>) {
  let left_ev = infer_wasm_evidence(ctx, left_expr);
  let right_ev = infer_wasm_evidence(ctx, right_expr);
  equality_boxed_operand_coercions_for_evidences(ctx, left_expr, &left_ev, false, right_expr, &right_ev, false)
}

fn is_nullable_nonzero_number_pair(
  ctx: &WasmGenCtx,
  left_ty: &CalcitTypeAnnotation,
  right_ty: &CalcitTypeAnnotation,
  left_expr: &Calcit,
  right_expr: &Calcit,
) -> bool {
  let matches_side = |nullable_ty: &CalcitTypeAnnotation, num_ty: &CalcitTypeAnnotation, num_expr: &Calcit| {
    matches!(
      nullable_ty,
      CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred)
        if matches!(
          expand_wasm_value_type(inner).as_ref(),
          CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)
        )
    ) && matches!(num_ty, CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
      && is_non_nil_colliding_number_literal(ctx, num_expr)
  };
  matches_side(left_ty, right_ty, right_expr) || matches_side(right_ty, left_ty, left_expr)
}

pub(super) fn validate_wasm_equality_operands(
  ctx: &mut WasmGenCtx,
  left_expr: &Calcit,
  right_expr: &Calcit,
  op_name: &str,
) -> Result<Option<bool>, String> {
  let left_ev = infer_wasm_evidence(ctx, left_expr);
  let right_ev = infer_wasm_evidence(ctx, right_expr);
  let left_type = expand_wasm_value_type(left_ev.scalar_origin.as_ref().unwrap_or(&left_ev.annotation));
  let right_type = expand_wasm_value_type(right_ev.scalar_origin.as_ref().unwrap_or(&right_ev.annotation));
  if matches!(left_type.as_ref(), CalcitTypeAnnotation::Never) || matches!(right_type.as_ref(), CalcitTypeAnnotation::Never) {
    return Ok(None);
  }

  let (left_coerce, right_coerce) = equality_boxed_operand_coercions(ctx, left_expr, right_expr);

  if let (Some(left_kind), Some(right_kind)) = (proven_disjoint_value_kind(&left_type), proven_disjoint_value_kind(&right_type)) {
    if left_kind != right_kind {
      return Ok(Some(false));
    }
    if left_kind == "set" {
      sets::check_set_union_types(ctx, left_expr, right_expr)?;
    } else if left_kind == "map" {
      maps::check_map_pair_key_types(ctx, left_expr, right_expr, op_name)?;
      if map_value_types_have_scalar_collision(&left_ev, &right_ev) && left_coerce.is_none() && right_coerce.is_none() {
        return Err(format!(
          "E_WASM_NIL_TYPE_EVIDENCE: {op_name} requires statically non-colliding Map value types in the current scalar ABI, found `{}` and `{}`",
          left_type.to_brief_string(),
          right_type.to_brief_string()
        ));
      }
    } else if left_kind == "list" {
      if let (Some(left_slots), Some(right_slots)) = (
        extract_fixed_list_slot_types(ctx, left_expr, &left_type),
        extract_fixed_list_slot_types(ctx, right_expr, &right_type),
      ) && fixed_list_slots_are_statically_disjoint(&left_slots, &right_slots, 0)
      {
        return Ok(Some(false));
      }
      if list_evidence_has_scalar_collision(&left_ev, &left_type, &right_ev, &right_type)
        && left_coerce.is_none()
        && right_coerce.is_none()
      {
        return Err(format!(
          "E_WASM_NIL_TYPE_EVIDENCE: {op_name} requires statically non-colliding list element types in the current scalar ABI, found `{}` and `{}`",
          left_type.to_brief_string(),
          right_type.to_brief_string()
        ));
      }
    } else if left_kind == "enum" && concrete_types_have_scalar_collision(&left_type, &right_type, 0) {
      return Err(format!(
        "E_WASM_NIL_TYPE_EVIDENCE: {op_name} requires statically non-colliding enum payload types in the current scalar ABI, found `{}` and `{}`",
        left_type.to_brief_string(),
        right_type.to_brief_string()
      ));
    }
    return Ok(None);
  }

  if (type_contains_union(&left_type) || type_contains_union(&right_type))
    && !nil_type_evidence_is_open(&left_type)
    && !nil_type_evidence_is_open(&right_type)
  {
    if let (Some(left_members), Some(right_members)) =
      (expand_closed_union_members(&left_type), expand_closed_union_members(&right_type))
      && left_members.iter().all(|lm| {
        right_members.iter().all(|rm| {
          matches!(
            (proven_disjoint_value_kind(lm), proven_disjoint_value_kind(rm)),
            (Some(lk), Some(rk)) if lk != rk
          )
        })
      })
    {
      return Ok(Some(false));
    }
    if !sets::set_comparison_can_erase_kind(&left_type, &right_type, 0) {
      return Ok(None);
    }
  }

  if is_nullable_nonzero_equality_pair(&left_type, &right_type) {
    if list_element_types_have_scalar_collision(&left_type, &right_type, 0) {
      return Err(format!(
        "E_WASM_NIL_TYPE_EVIDENCE: {op_name} requires statically non-colliding list element types in the current scalar ABI, found `{}` and `{}`",
        left_type.to_brief_string(),
        right_type.to_brief_string()
      ));
    }
    return Ok(None);
  }

  if is_nullable_nonzero_number_pair(ctx, &left_type, &right_type, left_expr, right_expr) {
    return Ok(None);
  }

  if is_safe_heap_type_against_open_dynamic(&left_type, 0)
    || is_safe_heap_type_against_open_dynamic(&right_type, 0)
    || (left_ev.storage == OpenStorage::Boxed && (operand_safe_against_open_boxed(&right_ev, &right_type) || right_coerce.is_some()))
    || (right_ev.storage == OpenStorage::Boxed && (operand_safe_against_open_boxed(&left_ev, &left_type) || left_coerce.is_some()))
  {
    if matches!(left_type.as_ref(), CalcitTypeAnnotation::Set(_)) {
      sets::check_set_union_types(ctx, left_expr, left_expr)?;
    }
    if matches!(right_type.as_ref(), CalcitTypeAnnotation::Set(_)) {
      sets::check_set_union_types(ctx, right_expr, right_expr)?;
    }
    return Ok(None);
  }

  Err(format!(
    "E_WASM_NIL_TYPE_EVIDENCE: {op_name} requires statically non-colliding scalar types in the current scalar ABI, found `{}` and `{}`",
    left_type.to_brief_string(),
    right_type.to_brief_string()
  ))
}

pub(super) fn emit_numeric_cmp_as_i32(ctx: &mut WasmGenCtx, is_lt: bool, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "numeric comparison")?;
  let mut mismatch = false;
  let mut operand_types = Vec::with_capacity(2);
  for operand in args {
    let annotation = infer_wasm_static_type(ctx, operand)
      .ok_or_else(|| "E_WASM_NIL_TYPE_EVIDENCE: numeric comparison requires concrete operand types before scalar erasure".to_owned())?;
    let proof = annotation.prove_with_bindings(&CalcitTypeAnnotation::Number, &mut TypeBindings::new());
    if proof.is_mismatch() {
      mismatch = true;
    } else if !proof.is_proven() {
      return Err(format!(
        "E_WASM_NIL_TYPE_EVIDENCE: numeric comparison cannot distinguish Number from an open `{}` operand",
        annotation.to_brief_string()
      ));
    }
    operand_types.push(expand_wasm_value_type(&annotation));
  }
  if mismatch {
    for operand in args {
      emit_expr(ctx, operand)?;
      ctx.emit(Instruction::Drop);
    }
    ctx.emit(Instruction::Unreachable);
    return Ok(());
  }
  let left_repr = NativeValRepr::from_type_annotation(&operand_types[0]);
  let right_repr = NativeValRepr::from_type_annotation(&operand_types[1]);
  match (left_repr, right_repr) {
    (NativeValRepr::Int32S, NativeValRepr::Int32S) => {
      emit_expr_as_repr(ctx, &args[0], NativeValRepr::Int32S)?;
      emit_expr_as_repr(ctx, &args[1], NativeValRepr::Int32S)?;
      ctx.emit(if is_lt { Instruction::I32LtS } else { Instruction::I32GtS });
    }
    (NativeValRepr::UInt32, NativeValRepr::UInt32) => {
      emit_expr_as_repr(ctx, &args[0], NativeValRepr::UInt32)?;
      emit_expr_as_repr(ctx, &args[1], NativeValRepr::UInt32)?;
      ctx.emit(if is_lt { Instruction::I32LtU } else { Instruction::I32GtU });
    }
    (NativeValRepr::Int64S, NativeValRepr::Int64S) => {
      emit_expr_as_repr(ctx, &args[0], NativeValRepr::Int64S)?;
      emit_expr_as_repr(ctx, &args[1], NativeValRepr::Int64S)?;
      ctx.emit(if is_lt { Instruction::I64LtS } else { Instruction::I64GtS });
    }
    (NativeValRepr::UInt64, NativeValRepr::UInt64) => {
      emit_expr_as_repr(ctx, &args[0], NativeValRepr::UInt64)?;
      emit_expr_as_repr(ctx, &args[1], NativeValRepr::UInt64)?;
      ctx.emit(if is_lt { Instruction::I64LtU } else { Instruction::I64GtU });
    }
    _ => {
      emit_unbox_number_operands(ctx, args)?;
      ctx.emit(if is_lt { Instruction::F64Lt } else { Instruction::F64Gt });
    }
  }
  Ok(())
}

fn try_emit_boxed_scalar_comparison(ctx: &mut WasmGenCtx, args: &[Calcit], identity: bool) -> Result<bool, String> {
  // Only inspect the header of the operand whose transport guarantees a heap value.
  // A raw Number may equal a live address and must never be probed as a pointer.
  let operands = [infer_wasm_evidence(ctx, &args[0]), infer_wasm_evidence(ctx, &args[1])];
  if identity && operands[0].storage == OpenStorage::Boxed && operands[1].storage == OpenStorage::Boxed {
    for expr in args {
      emit_expr(ctx, expr)?;
    }
    ctx.call_rt("__rt_identical_boxed");
    return Ok(true);
  }
  for (boxed, raw) in [(0, 1), (1, 0)] {
    let raw_type = expand_wasm_value_type(operands[raw].scalar_origin.as_ref().unwrap_or(&operands[raw].annotation));
    if operands[boxed].storage == OpenStorage::Boxed
      && matches!(operands[raw].storage, OpenStorage::Unspecified | OpenStorage::RawScalar)
      && matches!(
        raw_type.as_ref(),
        CalcitTypeAnnotation::Nullable(inner, NullableOrigin::Inferred)
          if matches!(expand_wasm_value_type(inner).as_ref(), CalcitTypeAnnotation::Tag)
      )
      && (operands[raw].storage == OpenStorage::RawScalar || expr_is_guaranteed_unboxed_scalar(ctx, &args[raw]))
    {
      let locals = [ctx.alloc_local(), ctx.alloc_local()];
      for (expr, local) in args.iter().zip(locals) {
        emit_expr(ctx, expr)?;
        ctx.emit(Instruction::LocalSet(local));
      }
      ctx.emit(Instruction::LocalGet(locals[raw]));
      ctx.emit(Instruction::I32Const(heap::ScalarKindTag::NilOrTag as i32));
      ctx.emit(Instruction::LocalGet(locals[boxed]));
      ctx.call_rt("__rt_eq_scalar_vs_boxed");
      return Ok(true);
    }
    if operands[boxed].storage == OpenStorage::Boxed
      && matches!(operands[raw].storage, OpenStorage::Unspecified | OpenStorage::RawScalar)
      && let Some(kind) = proven_scalar_kind(&raw_type)
      && (!identity || matches!(kind, "nil" | "bool" | "unit" | "number" | "tag"))
      && (operands[raw].storage == OpenStorage::RawScalar
        || expr_is_guaranteed_unboxed_scalar(ctx, &args[raw])
        || matches!(
          expand_wasm_value_type(&operands[raw].annotation).as_ref(),
          CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Unit
        )
        || (kind == "number" && resolve_known_number_literal(ctx, &args[raw]).is_some()))
    {
      let locals = [ctx.alloc_local(), ctx.alloc_local()];
      for (expr, local) in args.iter().zip(locals) {
        emit_expr(ctx, expr)?;
        ctx.emit(Instruction::LocalSet(local));
      }
      let same_kind = emit_has_heap_tag(ctx, locals[boxed], kind);
      ctx.emit(Instruction::LocalGet(same_kind));
      if matches!(kind, "nil" | "unit") {
        // Every runtime Nil or Unit has the same singleton value once its heap tag matches.
        return Ok(true);
      }
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
      ctx.emit(Instruction::LocalGet(locals[boxed]));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
      ctx.emit(Instruction::LocalGet(locals[raw]));
      if identity {
        // Numeric identity follows IEEE equality, including NaN != NaN.
        ctx.emit(Instruction::F64Eq);
      } else {
        emit_f64_value_eq(ctx);
      }
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::I32Const(0));
      ctx.emit(Instruction::End);
      return Ok(true);
    }
  }
  Ok(false)
}

fn emit_ref_identity(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  let left = emit_ptr_to_i32(ctx, &args[0])?;
  let right = emit_ptr_to_i32(ctx, &args[1])?;
  // Evaluating the second operand can promote the first cell.
  emit_canonical_ref_ptr(&mut ctx.instructions, left);
  emit_canonical_ref_ptr(&mut ctx.instructions, right);
  ctx.emit(Instruction::LocalGet(left));
  ctx.emit(Instruction::LocalGet(right));
  ctx.emit(Instruction::I32Eq);
  Ok(())
}

fn equality_operand_type(evidence: &WasmTypeEvidence) -> Arc<CalcitTypeAnnotation> {
  let ty = expand_wasm_value_type(&evidence.annotation);
  if matches!(ty.as_ref(), CalcitTypeAnnotation::Dynamic) {
    evidence.scalar_origin.as_ref().map(expand_wasm_value_type).unwrap_or(ty)
  } else {
    ty
  }
}

pub(super) fn emit_identical_as_i32(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "identical?")?;
  if try_emit_boxed_scalar_comparison(ctx, args, true)? {
    return Ok(());
  }
  let left_ev = infer_wasm_evidence(ctx, &args[0]);
  let right_ev = infer_wasm_evidence(ctx, &args[1]);
  let left_ty = Some(equality_operand_type(&left_ev));
  let right_ty = Some(equality_operand_type(&right_ev));
  let left_kind = left_ty.as_deref().and_then(proven_disjoint_value_kind);
  let right_kind = right_ty.as_deref().and_then(proven_disjoint_value_kind);
  // A raw Dynamic number can have exactly the same bits as a Ref address.
  if matches!((left_kind, right_kind), (Some("ref"), None) | (None, Some("ref"))) {
    return Err("E_WASM_REF_TYPE_EVIDENCE: identical? needs the other operand's kind to compare a Ref with an open value".into());
  }
  if let (Some(l), Some(r)) = (left_ty.as_ref(), right_ty.as_ref()) {
    if (type_contains_union(l) || type_contains_union(r))
      && !nil_type_evidence_is_open(l)
      && !nil_type_evidence_is_open(r)
      && let (Some(left_members), Some(right_members)) = (expand_closed_union_members(l), expand_closed_union_members(r))
      && left_members.iter().all(|lm| {
        right_members.iter().all(|rm| {
          matches!(
            (proven_disjoint_value_kind(lm), proven_disjoint_value_kind(rm)),
            (Some(lk), Some(rk)) if lk != rk
          )
        })
      })
    {
      emit_expr(ctx, &args[0])?;
      ctx.emit(Instruction::Drop);
      emit_expr(ctx, &args[1])?;
      ctx.emit(Instruction::Drop);
      ctx.emit(Instruction::I32Const(0));
      return Ok(());
    }
    if !matches!(l.as_ref(), CalcitTypeAnnotation::Never)
      && !matches!(r.as_ref(), CalcitTypeAnnotation::Never)
      && (left_kind.is_none() || right_kind.is_none())
    {
      let safe_closed_union = (type_contains_union(l) || type_contains_union(r))
        && !nil_type_evidence_is_open(l)
        && !nil_type_evidence_is_open(r)
        && !sets::set_comparison_can_erase_kind(l, r, 0);
      let safe_nullable = is_nullable_nonzero_equality_pair(l, r) || is_nullable_nonzero_number_pair(ctx, l, r, &args[0], &args[1]);
      let safe_boxed_open = (left_ev.storage == OpenStorage::Boxed && operand_safe_against_open_boxed(&right_ev, r))
        || (right_ev.storage == OpenStorage::Boxed && operand_safe_against_open_boxed(&left_ev, l))
        || (left_ev.storage == OpenStorage::Boxed && is_safe_heap_type_against_open_dynamic(r, 0))
        || (right_ev.storage == OpenStorage::Boxed && is_safe_heap_type_against_open_dynamic(l, 0));
      if !(safe_closed_union || safe_nullable || safe_boxed_open) {
        return Err(format!(
          "E_WASM_NIL_TYPE_EVIDENCE: identical? requires statically non-colliding scalar types in the current scalar ABI, found `{}` and `{}`",
          l.to_brief_string(),
          r.to_brief_string()
        ));
      }
    }
    if let (Some(left), Some(right)) = (left_kind, right_kind)
      && left != right
    {
      // Distinct Calcit kinds can share a machine value. Evaluate both operands for their effects.
      for operand in args {
        emit_expr(ctx, operand)?;
        ctx.emit(Instruction::Drop);
      }
      ctx.emit(Instruction::I32Const(0));
      return Ok(());
    }
    if matches!(
      (l.as_ref(), r.as_ref()),
      (CalcitTypeAnnotation::Ref(_, _), CalcitTypeAnnotation::Ref(_, _))
    ) {
      emit_ref_identity(ctx, args)?;
      return Ok(());
    }
    if matches!(
      (l.as_ref(), r.as_ref()),
      (CalcitTypeAnnotation::String, CalcitTypeAnnotation::String)
    ) {
      let a_ptr = emit_ptr_to_i32(ctx, &args[0])?;
      let b_ptr = emit_ptr_to_i32(ctx, &args[1])?;
      ctx.emit(Instruction::LocalGet(a_ptr));
      ctx.emit(Instruction::LocalGet(b_ptr));
      ctx.emit(Instruction::I32Eq);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
      ctx.emit(Instruction::I32Const(1));
      ctx.emit(Instruction::Else);
      ctx.emit(Instruction::LocalGet(a_ptr));
      ctx.emit(Instruction::LocalGet(b_ptr));
      ctx.call_rt("__rt_str_compare");
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::F64Eq);
      ctx.emit(Instruction::End);
      return Ok(());
    }
    let left_box_scalar = right_ev.storage == OpenStorage::Boxed && is_boxable_scalar_for_boxed_comparison(ctx, &args[0], &left_ev);
    let right_box_scalar = left_ev.storage == OpenStorage::Boxed && is_boxable_scalar_for_boxed_comparison(ctx, &args[1], &right_ev);
    if left_box_scalar || right_box_scalar {
      // Preserve left-to-right operand evaluation while bringing a proven
      // unboxed/unspecified scalar onto the canonical Boxed transport.
      if left_box_scalar {
        emit_storage_value(ctx, &args[0], NativeValRepr::F64, &OpenStorage::Boxed)?;
      } else {
        emit_expr(ctx, &args[0])?;
      }
      if right_box_scalar {
        emit_storage_value(ctx, &args[1], NativeValRepr::F64, &OpenStorage::Boxed)?;
      } else {
        emit_expr(ctx, &args[1])?;
      }
      ctx.call_rt("__rt_identical_boxed");
      return Ok(());
    }
    let lr = NativeValRepr::from_type_annotation(l);
    let rr = NativeValRepr::from_type_annotation(r);
    if lr == rr
      && lr.val_type() == ValType::I32
      && expr_is_guaranteed_unboxed_scalar(ctx, &args[0])
      && expr_is_guaranteed_unboxed_scalar(ctx, &args[1])
    {
      emit_expr_as_repr(ctx, &args[0], lr)?;
      emit_expr_as_repr(ctx, &args[1], rr)?;
      ctx.emit(Instruction::I32Eq);
      return Ok(());
    }
    if lr == rr && lr.val_type() == ValType::I64 {
      emit_expr_as_repr(ctx, &args[0], lr)?;
      emit_expr_as_repr(ctx, &args[1], rr)?;
      ctx.emit(Instruction::I64Eq);
      return Ok(());
    }
  }
  let left_non_string = left_kind.is_some_and(|kind| kind != "string");
  let right_non_string = right_kind.is_some_and(|kind| kind != "string");
  if left_non_string || right_non_string {
    emit_expr(ctx, &args[0])?;
    emit_expr(ctx, &args[1])?;
    ctx.emit(Instruction::F64Eq);
    return Ok(());
  }

  let a_val = ctx.alloc_local_typed(ValType::F64);
  let b_val = ctx.alloc_local_typed(ValType::F64);
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(a_val));
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(b_val));
  ctx.emit(Instruction::LocalGet(a_val));
  ctx.emit(Instruction::LocalGet(b_val));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::Else);
  let a_is_str = emit_is_string(ctx, a_val)?;
  let b_is_str = emit_is_string(ctx, b_val)?;
  ctx.emit(Instruction::LocalGet(a_is_str));
  ctx.emit(Instruction::LocalGet(b_is_str));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  ctx.emit(Instruction::LocalGet(a_val));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalGet(b_val));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.call_rt("__rt_str_compare");
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  Ok(())
}

/// Evaluate `=` on two operands, leaving `i32` (`1` = equal, `0` = not equal)
/// without `HEAP_MAGIC` probes for statically proven closed types.
pub(super) fn emit_equals_as_i32(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 2 {
    return Err(format!("= expects 2 args, got {}", args.len()));
  }

  if try_emit_boxed_scalar_comparison(ctx, args, false)? {
    return Ok(());
  }

  if let Some(false) = validate_wasm_equality_operands(ctx, &args[0], &args[1], "=")? {
    emit_expr(ctx, &args[0])?;
    ctx.emit(Instruction::Drop);
    emit_expr(ctx, &args[1])?;
    ctx.emit(Instruction::Drop);
    ctx.emit(Instruction::I32Const(0));
    return Ok(());
  }

  let left_buffer = buffer_literal_bytes(&args[0])?;
  let right_buffer = buffer_literal_bytes(&args[1])?;
  match (left_buffer, right_buffer) {
    (Some(left), Some(right)) => {
      ctx.emit(Instruction::I32Const(i32::from(left == right)));
      return Ok(());
    }
    (Some(bytes), None) => {
      emit_buffer_literal_equals_i32(ctx, &args[1], &bytes)?;
      return Ok(());
    }
    (None, Some(bytes)) => {
      emit_buffer_literal_equals_i32(ctx, &args[0], &bytes)?;
      return Ok(());
    }
    (None, None) => {}
  }

  let operands = [&args[0], &args[1]].map(|arg| infer_wasm_value_evidence(ctx, arg));
  if operands.iter().all(|ev| {
    ev.as_ref()
      .is_some_and(|ev| matches!(equality_operand_type(ev).as_ref(), CalcitTypeAnnotation::Ref(_, _)))
  }) {
    return emit_ref_identity(ctx, args);
  }
  let [left_ty, right_ty] = operands.map(|ev| ev.map(|ev| expand_wasm_value_type(&ev.annotation)));
  if let (Some(l), Some(r)) = (left_ty.as_ref(), right_ty.as_ref()) {
    match (l.as_ref(), r.as_ref()) {
      (CalcitTypeAnnotation::String, CalcitTypeAnnotation::String) | (CalcitTypeAnnotation::Buffer, CalcitTypeAnnotation::Buffer) => {
        let a_ptr = emit_ptr_to_i32(ctx, &args[0])?;
        let b_ptr = emit_ptr_to_i32(ctx, &args[1])?;
        ctx.emit(Instruction::LocalGet(a_ptr));
        ctx.emit(Instruction::LocalGet(b_ptr));
        ctx.emit(Instruction::I32Eq);
        ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
        ctx.emit(Instruction::I32Const(1));
        ctx.emit(Instruction::Else);
        ctx.emit(Instruction::LocalGet(a_ptr));
        ctx.emit(Instruction::LocalGet(b_ptr));
        ctx.call_rt("__rt_str_compare");
        ctx.emit(f64_const(0.0));
        ctx.emit(Instruction::F64Eq);
        ctx.emit(Instruction::End);
        return Ok(());
      }
      (CalcitTypeAnnotation::Bool, CalcitTypeAnnotation::Bool)
        if expr_is_guaranteed_unboxed_scalar(ctx, &args[0]) && expr_is_guaranteed_unboxed_scalar(ctx, &args[1]) =>
      {
        emit_expr_as_repr(ctx, &args[0], NativeValRepr::BoolI32)?;
        emit_expr_as_repr(ctx, &args[1], NativeValRepr::BoolI32)?;
        ctx.emit(Instruction::I32Eq);
        return Ok(());
      }
      (CalcitTypeAnnotation::Tag, CalcitTypeAnnotation::Tag)
        if expr_is_guaranteed_unboxed_scalar(ctx, &args[0]) && expr_is_guaranteed_unboxed_scalar(ctx, &args[1]) =>
      {
        emit_expr_as_repr(ctx, &args[0], NativeValRepr::TagI32)?;
        emit_expr_as_repr(ctx, &args[1], NativeValRepr::TagI32)?;
        ctx.emit(Instruction::I32Eq);
        return Ok(());
      }
      (CalcitTypeAnnotation::Unit, CalcitTypeAnnotation::Unit) => {
        emit_expr(ctx, &args[0])?;
        ctx.emit(Instruction::Drop);
        emit_expr(ctx, &args[1])?;
        ctx.emit(Instruction::Drop);
        ctx.emit(Instruction::I32Const(1));
        return Ok(());
      }
      (CalcitTypeAnnotation::Nil, CalcitTypeAnnotation::Nil)
        if expr_is_guaranteed_unboxed_scalar(ctx, &args[0]) && expr_is_guaranteed_unboxed_scalar(ctx, &args[1]) =>
      {
        emit_expr(ctx, &args[0])?;
        ctx.emit(Instruction::Drop);
        emit_expr(ctx, &args[1])?;
        ctx.emit(Instruction::Drop);
        ctx.emit(Instruction::I32Const(1));
        return Ok(());
      }
      _ => {
        let lr = NativeValRepr::from_type_annotation(l);
        let rr = NativeValRepr::from_type_annotation(r);
        match (lr, rr) {
          (NativeValRepr::Int32S, NativeValRepr::Int32S) | (NativeValRepr::UInt32, NativeValRepr::UInt32) => {
            emit_expr_as_repr(ctx, &args[0], lr)?;
            emit_expr_as_repr(ctx, &args[1], rr)?;
            ctx.emit(Instruction::I32Eq);
            return Ok(());
          }
          (NativeValRepr::Int64S, NativeValRepr::Int64S) | (NativeValRepr::UInt64, NativeValRepr::UInt64) => {
            emit_expr_as_repr(ctx, &args[0], lr)?;
            emit_expr_as_repr(ctx, &args[1], rr)?;
            ctx.emit(Instruction::I64Eq);
            return Ok(());
          }
          _ => {}
        }
      }
    }
  }

  let (left_coerce, right_coerce) = equality_boxed_operand_coercions(ctx, &args[0], &args[1]);
  let a = ctx.alloc_local();
  let b = ctx.alloc_local();
  if let Some(target) = &left_coerce {
    emit_storage_value(ctx, &args[0], NativeValRepr::F64, target)?;
  } else {
    emit_expr(ctx, &args[0])?;
  }
  ctx.emit(Instruction::LocalSet(a));
  if let Some(target) = &right_coerce {
    emit_storage_value(ctx, &args[1], NativeValRepr::F64, target)?;
  } else {
    emit_expr(ctx, &args[1])?;
  }
  ctx.emit(Instruction::LocalSet(b));

  if left_coerce.is_none() && right_coerce.is_none() && is_proven_number_pair(ctx, &args[0], &args[1]) {
    emit_normalize_proven_number_pair(ctx, &args[0], &args[1], a, b);
    ctx.emit(Instruction::LocalGet(a));
    ctx.emit(Instruction::LocalGet(b));
    emit_f64_value_eq(ctx);
    return Ok(());
  }

  if left_coerce.is_none() && right_coerce.is_none() {
    emit_normalize_proven_scalar_pair(ctx, &args[0], &args[1], a, b);
  }

  ctx.emit(Instruction::LocalGet(a));
  ctx.emit(Instruction::LocalGet(b));
  ctx.call_rt("__rt_value_equal");
  Ok(())
}

pub(super) fn emit_equals(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  emit_equals_as_i32(ctx, args)?;
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

pub(super) fn emit_variadic_equals(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() == 1 {
    emit_expr(ctx, &args[0])?;
    ctx.emit(Instruction::Drop);
    ctx.emit(f64_const(1.0));
    return Ok(());
  }
  if args.len() <= 2 {
    return emit_equals(ctx, args);
  }
  let mut any_statically_false = false;
  let mut arg_coercions: Vec<Option<OpenStorage>> = vec![None; args.len()];
  for pair in args.windows(2) {
    if let Some(false) = validate_wasm_equality_operands(ctx, &pair[0], &pair[1], "=")? {
      any_statically_false = true;
    }
  }
  loop {
    let mut changed = false;
    for (idx, pair) in args.windows(2).enumerate() {
      let mut left_ev = infer_wasm_evidence(ctx, &pair[0]);
      if let Some(target) = &arg_coercions[idx] {
        left_ev.storage = target.clone();
      }
      let mut right_ev = infer_wasm_evidence(ctx, &pair[1]);
      if let Some(target) = &arg_coercions[idx + 1] {
        right_ev.storage = target.clone();
      }
      let (lc, rc) = equality_boxed_operand_coercions_for_evidences(
        ctx,
        &pair[0],
        &left_ev,
        arg_coercions[idx] == Some(OpenStorage::Boxed),
        &pair[1],
        &right_ev,
        arg_coercions[idx + 1] == Some(OpenStorage::Boxed),
      );
      if lc.is_some() && arg_coercions[idx].is_none() {
        arg_coercions[idx] = lc;
        changed = true;
      }
      if rc.is_some() && arg_coercions[idx + 1].is_none() {
        arg_coercions[idx + 1] = rc;
        changed = true;
      }
    }
    if !changed {
      break;
    }
  }
  let mut locals = Vec::with_capacity(args.len());
  for (arg, coerce) in args.iter().zip(arg_coercions.iter()) {
    let local = ctx.alloc_local();
    if let Some(target) = coerce {
      emit_storage_value(ctx, arg, NativeValRepr::F64, target)?;
    } else {
      emit_expr(ctx, arg)?;
    }
    ctx.emit(Instruction::LocalSet(local));
    locals.push(local);
  }
  if any_statically_false {
    ctx.emit(f64_const(0.0));
    return Ok(());
  }
  let all_eq = ctx.alloc_i32(1);
  let pair_eq = ctx.alloc_local_typed(ValType::I32);
  for idx in 0..locals.len().saturating_sub(1) {
    let both_uncoerced = arg_coercions[idx].is_none() && arg_coercions[idx + 1].is_none();
    if both_uncoerced && is_proven_number_pair(ctx, &args[idx], &args[idx + 1]) {
      // Normalize fresh copies per pair so a shared middle operand keeps its original bits.
      let left = ctx.alloc_local();
      let right = ctx.alloc_local();
      ctx.emit(Instruction::LocalGet(locals[idx]));
      ctx.emit(Instruction::LocalSet(left));
      ctx.emit(Instruction::LocalGet(locals[idx + 1]));
      ctx.emit(Instruction::LocalSet(right));
      emit_normalize_proven_number_pair(ctx, &args[idx], &args[idx + 1], left, right);
      ctx.emit(Instruction::LocalGet(left));
      ctx.emit(Instruction::LocalGet(right));
      emit_f64_value_eq(ctx);
      ctx.emit(Instruction::LocalSet(pair_eq));
    } else {
      if both_uncoerced {
        let left = ctx.alloc_local();
        let right = ctx.alloc_local();
        ctx.emit(Instruction::LocalGet(locals[idx]));
        ctx.emit(Instruction::LocalSet(left));
        ctx.emit(Instruction::LocalGet(locals[idx + 1]));
        ctx.emit(Instruction::LocalSet(right));
        emit_normalize_proven_scalar_pair(ctx, &args[idx], &args[idx + 1], left, right);
        ctx.emit(Instruction::LocalGet(left));
        ctx.emit(Instruction::LocalGet(right));
      } else {
        ctx.emit(Instruction::LocalGet(locals[idx]));
        ctx.emit(Instruction::LocalGet(locals[idx + 1]));
      }
      ctx.call_rt("__rt_value_equal");
      ctx.emit(Instruction::LocalSet(pair_eq));
    }
    ctx.emit(Instruction::LocalGet(all_eq));
    ctx.emit(Instruction::LocalGet(pair_eq));
    ctx.emit(Instruction::I32And);
    ctx.emit(Instruction::LocalSet(all_eq));
  }
  ctx.emit(Instruction::LocalGet(all_eq));
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

pub(super) fn emit_not_equals(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "not=")?;
  emit_equals(ctx, args)?;
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

pub(super) fn buffer_literal_bytes(value: &Calcit) -> Result<Option<Vec<u8>>, String> {
  let Calcit::List(items) = value else {
    return Ok(None);
  };
  let Some(head) = items.first() else {
    return Ok(None);
  };
  let is_buffer = matches!(head, Calcit::Proc(CalcitProc::NativeBuffer))
    || matches!(head, Calcit::Import(import) if import.def.as_ref() == "&buffer")
    || matches!(head, Calcit::Symbol { sym, .. } if sym.as_ref() == "&buffer");
  if !is_buffer {
    return Ok(None);
  }
  if items.len() == 1 {
    return Ok(None);
  }
  let mut bytes = Vec::with_capacity(items.len() - 1);
  for item in items.iter().skip(1) {
    match item {
      Calcit::Number(value) => bytes.push(value.round() as u8),
      Calcit::Str(value) if value.len() == 2 && value.bytes().all(|b| b.is_ascii_hexdigit()) => {
        let Ok(byte) = u8::from_str_radix(value, 16) else {
          return Ok(None);
        };
        bytes.push(byte);
      }
      _ => return Ok(None),
    }
  }
  Ok(Some(bytes))
}

pub(super) fn emit_buffer_literal_equals_i32(ctx: &mut WasmGenCtx, value: &Calcit, bytes: &[u8]) -> Result<(), String> {
  let result = ctx.alloc_i32(0);
  let known_buffer =
    infer_wasm_static_type(ctx, value).is_some_and(|ty| matches!(expand_wasm_value_type(&ty).as_ref(), CalcitTypeAnnotation::Buffer));
  let ptr = if known_buffer {
    emit_ptr_to_i32(ctx, value)?
  } else {
    emit_expr(ctx, value)?;
    let val_local = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(val_local));
    let ptr = ctx.alloc_local_typed(ValType::I32);
    let is_heap = emit_is_heap_value(ctx, val_local);
    ctx.emit(Instruction::LocalGet(is_heap));
    ctx.begin_block_if();
    ctx.emit(Instruction::LocalGet(val_local));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::LocalSet(ptr));
    ctx.emit(Instruction::LocalGet(ptr));
    ctx.emit(Instruction::I32Const(4));
    ctx.emit(Instruction::I32Sub);
    ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
    ctx.emit(Instruction::I32Const(
      *ctx.tag_index.get("buffer").ok_or("buffer tag not found")? as i32
    ));
    ctx.emit(Instruction::I32Eq);
    ctx.begin_block_if();
    ptr
  };
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(f64_const(bytes.len() as f64));
  ctx.emit(Instruction::F64Eq);
  ctx.begin_block_if();
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::LocalSet(result));
  for (index, byte) in bytes.iter().enumerate() {
    ctx.emit(Instruction::LocalGet(ptr));
    ctx.emit(Instruction::I32Load8U(mem_arg_byte(8 + index as u64)));
    ctx.emit(Instruction::I32Const(i32::from(*byte)));
    ctx.emit(Instruction::I32Ne);
    ctx.begin_block_if();
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::LocalSet(result));
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::End);
  if !known_buffer {
    ctx.emit(Instruction::End);
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::LocalGet(result));
  Ok(())
}

#[allow(dead_code)]
pub(super) fn emit_buffer_literal_equals(ctx: &mut WasmGenCtx, value: &Calcit, bytes: &[u8]) -> Result<(), String> {
  emit_buffer_literal_equals_i32(ctx, value, bytes)?;
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// Emit a binary bitwise operation: convert both args to i32, apply op, convert back to f64.
pub(super) fn emit_bitwise_binary(ctx: &mut WasmGenCtx, instr: Instruction<'static>, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 2 {
    return Err(format!("{instr:?} expects 2 args, got {}", args.len()));
  }
  emit_i32_operand(ctx, &args[0])?;
  emit_i32_operand(ctx, &args[1])?;
  ctx.emit(instr);
  ctx.emit(Instruction::F64ConvertI32S);
  Ok(())
}

/// Bitwise operands are integers within i32 (docs/data/number.md): a fractional or NaN
/// operand traps here, and `i32.trunc_f64_s` traps on infinities and values outside i32.
pub(super) fn emit_i32_operand(ctx: &mut WasmGenCtx, arg: &Calcit) -> Result<(), String> {
  let value = ctx.alloc_local();
  emit_expr(ctx, arg)?;
  ctx.emit(Instruction::LocalSet(value));
  let mut checks = vec![
    Instruction::LocalGet(value),
    Instruction::F64Trunc,
    Instruction::LocalGet(value),
    Instruction::F64Ne,
  ];
  component_trap_if(&mut checks);
  for instruction in checks {
    ctx.emit(instruction);
  }
  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(Instruction::I32TruncF64S);
  Ok(())
}
