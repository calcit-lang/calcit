use super::*;

// ===========================================================================
// Map operations — outer layout: [count:u32 @ 0][kv_kind:u32 @ 4][root_ptr:i32 @ 8][reserved:i32 @ 12]
// Flat buffer layout: [count:u32 @ 0][kv_kind:u32 @ 4][k0:f64 @ 8][v0:f64 @ 16]...
// ===========================================================================

// Typed boolean keys must hash identically whether they came from a literal
// or from a checked, boxed value at an open boundary.
fn emit_map_key(ctx: &mut WasmGenCtx, key: &Calcit) -> Result<(), String> {
  if ctx.has_boxed_json_scalars
    && !expr_is_guaranteed_unboxed_scalar(ctx, key)
    && infer_wasm_evidence(ctx, key).storage != OpenStorage::Boxed
    && infer_wasm_static_type(ctx, key).is_some_and(|ty| matches!(ty.as_ref(), CalcitTypeAnnotation::Bool))
  {
    emit_expr_as_repr(ctx, key, NativeValRepr::BoolI32)?;
    ctx.emit(Instruction::F64ConvertI32U);
    Ok(())
  } else {
    emit_expr(ctx, key)
  }
}

fn emit_extract_key_kind(ctx: &mut WasmGenCtx, kv_header_i32: u32) -> u32 {
  let k_desc = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(kv_header_i32));
  ctx.emit(Instruction::I32Const(heap::SLOT_KIND_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalGet(kv_header_i32));
  ctx.emit(Instruction::I32Const(heap::MAP_KEY_STRICT_BOXED_FLAG as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(kv_header_i32));
  ctx.emit(Instruction::I32Const(
    (heap::SCALAR_TAG_MASK << heap::MAP_KEY_SCALAR_TAG_SHIFT) as i32,
  ));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(3));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalSet(k_desc));
  k_desc
}

fn emit_extract_kv_kinds(ctx: &mut WasmGenCtx, kv_header_i32: u32) -> (u32, u32) {
  let k_desc = emit_extract_key_kind(ctx, kv_header_i32);
  let v_desc = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(kv_header_i32));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Const(heap::SLOT_KIND_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalGet(kv_header_i32));
  ctx.emit(Instruction::I32Const(heap::MAP_VAL_STRICT_BOXED_FLAG as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(3));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(kv_header_i32));
  ctx.emit(Instruction::I32Const(
    (heap::SCALAR_TAG_MASK << heap::MAP_VAL_SCALAR_TAG_SHIFT) as i32,
  ));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(6));
  ctx.emit(Instruction::I32ShrU);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalSet(v_desc));
  (k_desc, v_desc)
}

fn emit_pack_kv_kinds(ctx: &mut WasmGenCtx, k_desc_i32: u32, v_desc_i32: u32) -> u32 {
  let out = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(k_desc_i32));
  ctx.emit(Instruction::I32Const(heap::SLOT_KIND_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalGet(v_desc_i32));
  ctx.emit(Instruction::I32Const(heap::SLOT_KIND_MASK as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Shl);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(k_desc_i32));
  ctx.emit(Instruction::I32Const(heap::ELEM_STRICT_BOXED_FLAG as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Shl);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(v_desc_i32));
  ctx.emit(Instruction::I32Const(heap::ELEM_STRICT_BOXED_FLAG as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(3));
  ctx.emit(Instruction::I32Shl);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(k_desc_i32));
  ctx.emit(Instruction::I32Const((heap::SCALAR_TAG_MASK << heap::ELEM_SCALAR_TAG_SHIFT) as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(3));
  ctx.emit(Instruction::I32Shl);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(v_desc_i32));
  ctx.emit(Instruction::I32Const((heap::SCALAR_TAG_MASK << heap::ELEM_SCALAR_TAG_SHIFT) as i32));
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Const(6));
  ctx.emit(Instruction::I32Shl);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalSet(out));
  out
}

// The two key operands are already on the stack, in the order of these kinds.
fn emit_map_pair_key_equal(ctx: &mut WasmGenCtx, left_kind: u32, right_kind: u32) {
  ctx.emit(Instruction::LocalGet(left_kind));
  ctx.emit(Instruction::LocalGet(right_kind));
  ctx.call_rt("__rt_map_pair_key_equal");
}

fn normalize_map_key_type(annotation: &Arc<CalcitTypeAnnotation>) -> Arc<CalcitTypeAnnotation> {
  let expanded = expand_wasm_value_type(annotation);
  if matches!(expanded.as_ref(), CalcitTypeAnnotation::StructValue(_)) {
    Arc::new(CalcitTypeAnnotation::Tag)
  } else {
    expanded
  }
}

fn is_empty_map_literal(expr: &Calcit) -> bool {
  matches!(
    expr,
    Calcit::List(xs) if xs.len() == 1 && matches!(xs.first(), Some(Calcit::Proc(CalcitProc::NativeMap)))
  )
}

fn map_evidence_keys_are_open_boxed(ev: &WasmTypeEvidence) -> bool {
  sets::set_evidence_is_open_boxed(ev)
}

fn infer_map_key_types(ctx: &mut WasmGenCtx, map_expr: &Calcit, op_name: &str) -> Result<Vec<Arc<CalcitTypeAnnotation>>, String> {
  let evidence = infer_wasm_evidence(ctx, map_expr);
  let map_keys_boxed = map_evidence_keys_are_open_boxed(&evidence);
  if let Some(member_types) = evidence.set_member_types {
    let normalized = member_types.iter().map(normalize_map_key_type).collect::<Vec<_>>();
    for (idx, left) in normalized.iter().enumerate() {
      if !map_keys_boxed && sets::set_comparison_can_erase_kind(left, left, 0) {
        return Err(format!(
          "E_WASM_SET_ELEMENT_KIND: {op_name} requires statically non-colliding Map key kinds in the current scalar ABI, found `{}`",
          left.to_brief_string()
        ));
      }
      for right in normalized.iter().skip(idx + 1) {
        if !map_keys_boxed
          && sets::set_comparison_can_erase_kind(left, right, 0)
          && !sets::are_disjoint_number_and_heap_types(left, right)
        {
          return Err(format!(
            "E_WASM_SET_ELEMENT_KIND: {op_name} cannot mix `{}` and `{}` keys in the current scalar ABI",
            left.to_brief_string(),
            right.to_brief_string()
          ));
        }
      }
    }
    return Ok(normalized);
  }
  let mut expanded = CalcitTypeAnnotation::expand_schema_alias(&evidence.annotation);
  if matches!(expanded.as_ref(), CalcitTypeAnnotation::Dynamic)
    && let Some(hint) = &evidence.codec_hint
  {
    expanded = CalcitTypeAnnotation::expand_schema_alias(hint);
  }
  match expanded.as_ref() {
    CalcitTypeAnnotation::Map(key_ty, _) => {
      let key_ty = normalize_map_key_type(key_ty);
      if map_keys_boxed {
        return Ok(vec![]);
      }
      if matches!(
        key_ty.as_ref(),
        CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::TypeSlot(_)
      ) && is_empty_map_literal(map_expr)
      {
        return Ok(vec![]);
      }
      if sets::set_comparison_can_erase_kind(&key_ty, &key_ty, 0) {
        return Err(format!(
          "E_WASM_SET_ELEMENT_KIND: {op_name} requires a statically non-colliding Map key type in the current scalar ABI, found `{}`",
          key_ty.to_brief_string()
        ));
      }
      Ok(vec![key_ty])
    }
    CalcitTypeAnnotation::StructValue(_) => Ok(vec![Arc::new(CalcitTypeAnnotation::Tag)]),
    other => Err(format!(
      "E_WASM_SET_ELEMENT_KIND: {op_name} requires a statically proven Map key type in the current scalar ABI, found `{}`",
      other.to_brief_string()
    )),
  }
}

fn check_map_key_lookup_types(ctx: &mut WasmGenCtx, map_expr: &Calcit, key_expr: &Calcit, op_name: &str) -> Result<bool, String> {
  let map_key_types = infer_map_key_types(ctx, map_expr, op_name)?;
  let key_evidence = infer_wasm_evidence(ctx, key_expr);
  let key_boxed = key_evidence.storage == OpenStorage::Boxed;
  let key_ty = normalize_map_key_type(key_evidence.scalar_origin.as_ref().unwrap_or(&key_evidence.annotation));
  if !key_boxed && sets::set_comparison_can_erase_kind(&key_ty, &key_ty, 0) {
    return Err(format!(
      "E_WASM_SET_ELEMENT_KIND: {op_name} requires a statically non-colliding key type in the current scalar ABI, found `{}`",
      key_ty.to_brief_string()
    ));
  }
  if map_key_types.is_empty() || key_boxed {
    return Ok(false);
  }
  let mut all_disjoint = true;
  for map_key_ty in &map_key_types {
    if !sets::set_comparison_can_erase_kind(map_key_ty, &key_ty, 0) {
      all_disjoint = false;
      continue;
    }
    if let (Some(left_kind), Some(right_kind)) = (proven_disjoint_value_kind(map_key_ty), proven_disjoint_value_kind(&key_ty))
      && left_kind != right_kind
    {
      continue;
    }
    return Err(format!(
      "E_WASM_SET_ELEMENT_KIND: {op_name} cannot compare Map key type `{}` with lookup key `{}` in the current scalar ABI",
      map_key_ty.to_brief_string(),
      key_ty.to_brief_string()
    ));
  }
  Ok(all_disjoint)
}

pub(super) fn check_map_pair_key_types(
  ctx: &mut WasmGenCtx,
  left_map: &Calcit,
  right_map: &Calcit,
  op_name: &str,
) -> Result<(), String> {
  let left_keys = infer_map_key_types(ctx, left_map, op_name)?;
  let right_keys = infer_map_key_types(ctx, right_map, op_name)?;
  if left_keys.is_empty() || right_keys.is_empty() {
    return Ok(());
  }
  for left in &left_keys {
    for right in &right_keys {
      if sets::set_comparison_can_erase_kind(left, right, 0) && !sets::are_disjoint_number_and_heap_types(left, right) {
        return Err(format!(
          "E_WASM_SET_ELEMENT_KIND: {op_name} cannot combine Map key types `{}` and `{}` in the current scalar ABI",
          left.to_brief_string(),
          right.to_brief_string()
        ));
      }
    }
  }
  Ok(())
}

fn emit_map_value(ctx: &mut WasmGenCtx, value: &Calcit, evidence: &WasmTypeEvidence, storage: &OpenStorage) -> Result<(), String> {
  if *storage == OpenStorage::Boxed && evidence.storage != OpenStorage::Boxed {
    let ty = expand_wasm_value_type(evidence.scalar_origin.as_ref().unwrap_or(&evidence.annotation));
    if proven_scalar_kind(&ty) == Some("number")
      && !expr_is_guaranteed_unboxed_scalar(ctx, value)
      && evidence.storage != OpenStorage::RawScalar
      && resolve_known_number_literal(ctx, value).is_none()
    {
      return Err("E_WASM_NIL_TYPE_EVIDENCE: open Map requires a proven numeric representation".into());
    }
  }
  emit_storage_value(ctx, value, NativeValRepr::F64, storage)
}

/// `&{} key0 val0 key1 val1 ...` — create a map (key-value pairs).
pub(super) fn emit_map_new(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  emit_map_new_with_mode(ctx, args, false)
}

/// `&{} ...` coerced so every map value uses `STRICT_BOXED` storage.
pub(super) fn emit_map_new_strict_boxed(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  emit_map_new_with_mode(ctx, args, true)
}

fn emit_map_new_with_mode(ctx: &mut WasmGenCtx, args: &[Calcit], force_strict_boxed: bool) -> Result<(), String> {
  if !args.len().is_multiple_of(2) {
    return Err("&{} expects even number of args (key-value pairs)".into());
  }
  let count = args.len() / 2;
  let k_descs: Vec<u32> = (0..count)
    .map(|i| ContainerSlotKind::infer_expr_slot_desc(ctx, &args[i * 2]))
    .collect();
  let k_desc = k_descs
    .iter()
    .copied()
    .fold(ContainerSlotKind::EmptyUntyped as u32, heap::join_slot_desc_const);
  let values = args
    .iter()
    .skip(1)
    .step_by(2)
    .map(|value| infer_wasm_evidence(ctx, value))
    .collect::<Vec<_>>();
  let storage = if force_strict_boxed {
    OpenStorage::Boxed
  } else {
    OpenStorage::map_value_storage(
      &values,
      args.iter().skip(1).step_by(2).all(OpenStorage::literal_scalar),
      args.iter().step_by(2).all(|key| matches!(key, Calcit::Tag(_))),
    )
    .ok_or("E_WASM_NIL_TYPE_EVIDENCE: incompatible map value representations")?
  };
  let unboxed_scalar_tags: Vec<Option<heap::ScalarKindTag>> = if force_strict_boxed || storage == OpenStorage::Boxed {
    vec![None; count]
  } else {
    values
      .iter()
      .map(|ev| heap::closed_scalar_tag_for_unboxed_container(ctx, ev))
      .collect()
  };
  let v_descs: Vec<u32> = (0..count)
    .map(|i| match unboxed_scalar_tags[i] {
      Some(scalar_tag) => heap::pack_slot_desc(ContainerSlotKind::PureScalar, false, scalar_tag),
      None => ContainerSlotKind::infer_expr_slot_desc(ctx, &args[i * 2 + 1]),
    })
    .collect();
  let v_desc = v_descs
    .iter()
    .copied()
    .fold(ContainerSlotKind::EmptyUntyped as u32, heap::join_slot_desc_const);
  let has_strict_boxed_entry = v_descs.iter().any(|&d| (d & heap::ELEM_STRICT_BOXED_FLAG) != 0);
  let has_unboxed_scalar_val = storage != OpenStorage::Boxed
    && v_descs
      .iter()
      .any(|&d| (d & heap::SLOT_KIND_MASK) == ContainerSlotKind::PureScalar as u32);
  let effective_boxed = force_strict_boxed || storage == OpenStorage::Boxed || (has_strict_boxed_entry && has_unboxed_scalar_val);
  let v_desc = if effective_boxed {
    heap::pack_slot_desc(ContainerSlotKind::DynamicBoxed, true, heap::ScalarKindTag::Unknown)
  } else if (v_desc & heap::ELEM_STRICT_BOXED_FLAG) != 0 && has_unboxed_scalar_val {
    // Only non-strict PureScalar + ExactHeapPtr joins drop the joined flag;
    // any actual `ELEM_STRICT_BOXED_FLAG` entry triggers `effective_boxed` above.
    ContainerSlotKind::DynamicBoxed as u32
  } else {
    v_desc
  };
  let kv_header = heap::pack_map_kv_header(k_desc, v_desc);
  let count_local = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::I32Const(count as i32));
  ctx.emit(Instruction::LocalSet(count_local));

  let total_slots = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(count_local));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(total_slots));
  let root = emit_alloc_typed_container(ctx, count_local, total_slots, "map", kv_header);
  let box_keys_strict = (k_desc & heap::ELEM_STRICT_BOXED_FLAG) != 0;

  for i in 0..count {
    // key at offset 8 + i*16
    ctx.emit(Instruction::LocalGet(root));
    emit_map_key(ctx, &args[i * 2])?;
    if box_keys_strict
      && (k_descs[i] & heap::SLOT_KIND_MASK) == ContainerSlotKind::PureScalar as u32
      && let tag = (k_descs[i] >> heap::ELEM_SCALAR_TAG_SHIFT) & heap::SCALAR_TAG_MASK
      && tag != 0
    {
      ctx.emit(Instruction::I32Const(tag as i32));
      ctx.call_rt("__rt_box_scalar_by_tag");
    }
    ctx.emit(Instruction::F64Store(mem_arg_f64((8 + i * 16) as u64)));
    // value at offset 16 + i*16
    ctx.emit(Instruction::LocalGet(root));
    if effective_boxed {
      emit_storage_value(ctx, &args[i * 2 + 1], NativeValRepr::F64, &OpenStorage::Boxed)?;
    } else if let Some(scalar_tag) = unboxed_scalar_tags[i] {
      let val_local = ctx.alloc_local();
      emit_expr(ctx, &args[i * 2 + 1])?;
      ctx.emit(Instruction::LocalSet(val_local));
      heap::emit_unbox_local_by_scalar_tag(ctx, val_local, scalar_tag);
      ctx.emit(Instruction::LocalGet(val_local));
    } else {
      emit_map_value(ctx, &args[i * 2 + 1], &values[i], &storage)?;
    }
    ctx.emit(Instruction::F64Store(mem_arg_f64((16 + i * 16) as u64)));
  }

  ctx.emit(Instruction::LocalGet(root));
  ctx.call_rt("__rt_map_root_from_flat");
  let hashed_root = ctx.alloc_local_typed(ValType::I32);
  let actual_count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalSet(hashed_root));
  ctx.emit(Instruction::LocalSet(actual_count));
  let ptr = emit_alloc_map_with_root_kind(ctx, actual_count, hashed_root, kv_header);
  ctx.ptr_to_f64(ptr);
  Ok(())
}

/// `&map:get map key` — linear scan for key; returns value or nil.
pub(super) fn emit_map_get_op(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&map:get")?;
  let statically_disjoint = check_map_key_lookup_types(ctx, &args[0], &args[1], "&map:get")?;
  let ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let target = ctx.alloc_local();
  emit_map_key(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(target));
  let key_desc = heap::emit_normalize_expr_slot_desc(ctx, &args[1], target);
  if statically_disjoint {
    emit_option_enum(ctx, None)?;
    return Ok(());
  }
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::LocalGet(target));
  ctx.emit(Instruction::I32Const(key_desc as i32));
  ctx.call_rt("__rt_map_contains_key_typed");
  let found_idx = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalSet(found_idx));
  ctx.emit(Instruction::LocalGet(found_idx));
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  let value = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::LocalGet(target));
  ctx.emit(Instruction::I32Const(key_desc as i32));
  ctx.call_rt("__rt_map_get_value_typed");
  ctx.emit(Instruction::LocalSet(value));
  let map_storage = infer_wasm_evidence(ctx, &args[0]).storage;
  if map_storage.map_has_boxed_values() || map_storage == OpenStorage::Boxed {
    heap::emit_box_map_value_from_ptr(ctx, ptr, value);
  }
  emit_option_enum(ctx, Some(value))?;
  ctx.emit(Instruction::Else);
  emit_option_enum(ctx, None)?;
  ctx.emit(Instruction::End);
  Ok(())
}

/// `&map:contains? map key` — scan for key, return bool.
pub(super) fn emit_map_contains(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&map:contains?")?;
  let statically_disjoint = check_map_key_lookup_types(ctx, &args[0], &args[1], "&map:contains?")?;
  let ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let target = ctx.alloc_local();
  emit_map_key(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(target));
  let key_desc = heap::emit_normalize_expr_slot_desc(ctx, &args[1], target);
  if statically_disjoint {
    ctx.emit(f64_const(0.0));
    return Ok(());
  }
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::LocalGet(target));
  ctx.emit(Instruction::I32Const(key_desc as i32));
  ctx.call_rt("__rt_map_contains_key_typed");
  let found_idx = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalSet(found_idx));
  ctx.emit(f64_const(1.0));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::LocalGet(found_idx));
  ctx.emit(Instruction::Select);
  Ok(())
}

/// `&map:includes? map value` — scan values for match.
pub(super) fn emit_map_includes(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&map:includes?")?;
  let map_storage = infer_wasm_evidence(ctx, &args[0]).storage;
  let boxed = map_storage.map_has_boxed_values() || map_storage == OpenStorage::Boxed;
  let ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let value = &args[1];
  let evidence = infer_wasm_evidence(ctx, value);
  let target_local = ctx.alloc_local();
  let target_desc = if boxed {
    emit_map_value(ctx, value, &evidence, &OpenStorage::Boxed)?;
    ctx.emit(Instruction::LocalSet(target_local));
    heap::pack_slot_desc(ContainerSlotKind::DynamicBoxed, true, heap::ScalarKindTag::Unknown)
  } else {
    emit_expr(ctx, value)?;
    ctx.emit(Instruction::LocalSet(target_local));
    heap::emit_normalize_expr_slot_desc(ctx, value, target_local)
  };
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::LocalGet(target_local));
  ctx.emit(Instruction::I32Const(target_desc as i32));
  ctx.call_rt("__rt_map_contains_value");
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// `&map:assoc map key value ...` — associate pairs in argument order.
pub(super) fn emit_map_assoc(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() < 3 || args.len().is_multiple_of(2) {
    return Err("&map:assoc expects a map followed by one or more key/value pairs".into());
  }
  let mut all_key_types = infer_map_key_types(ctx, &args[0], "&map:assoc")?;
  let map_keys_boxed = map_evidence_keys_are_open_boxed(&infer_wasm_evidence(ctx, &args[0]));
  for [key_expr, _] in args[1..].as_chunks::<2>().0 {
    let key_ev = infer_wasm_evidence(ctx, key_expr);
    let key_boxed = key_ev.storage == OpenStorage::Boxed;
    let key_ty = normalize_map_key_type(&key_ev.annotation);
    if !key_boxed && sets::set_comparison_can_erase_kind(&key_ty, &key_ty, 0) {
      return Err(format!(
        "E_WASM_SET_ELEMENT_KIND: &map:assoc requires statically non-colliding key types in the current scalar ABI, found `{}`",
        key_ty.to_brief_string()
      ));
    }
    if !map_keys_boxed && !key_boxed {
      for existing in &all_key_types {
        if sets::set_comparison_can_erase_kind(existing, &key_ty, 0) && !sets::are_disjoint_number_and_heap_types(existing, &key_ty) {
          return Err(format!(
            "E_WASM_SET_ELEMENT_KIND: &map:assoc cannot mix `{}` and `{}` keys in the current scalar ABI",
            existing.to_brief_string(),
            key_ty.to_brief_string()
          ));
        }
      }
    }
    all_key_types.push(key_ty);
  }
  let map_storage = infer_wasm_evidence(ctx, &args[0]).storage;
  let boxed_values = map_storage.map_has_boxed_values() || map_storage == OpenStorage::Boxed;
  let accumulator = emit_ptr_to_i32(ctx, &args[0])?;
  let key = ctx.alloc_local();
  let val = ctx.alloc_local();
  for [key_expr, value_expr] in args[1..].as_chunks::<2>().0 {
    emit_map_key(ctx, key_expr)?;
    ctx.emit(Instruction::LocalSet(key));
    let add_k_desc = heap::emit_normalize_expr_slot_desc(ctx, key_expr, key);
    let add_v_desc = if boxed_values {
      let ev = infer_wasm_evidence(ctx, value_expr);
      emit_map_value(ctx, value_expr, &ev, &OpenStorage::Boxed)?;
      ctx.emit(Instruction::LocalSet(val));
      heap::pack_slot_desc(ContainerSlotKind::DynamicBoxed, true, heap::ScalarKindTag::Unknown)
    } else {
      emit_expr(ctx, value_expr)?;
      ctx.emit(Instruction::LocalSet(val));
      heap::emit_unbox_closed_scalar_slot(ctx, value_expr, val)
        .unwrap_or_else(|| heap::emit_normalize_expr_slot_desc(ctx, value_expr, val))
    };
    let add_kv_header = heap::pack_map_kv_header(add_k_desc, add_v_desc);
    ctx.emit(Instruction::LocalGet(accumulator));
    ctx.emit(Instruction::LocalGet(key));
    ctx.emit(Instruction::LocalGet(val));
    ctx.emit(Instruction::I32Const(add_kv_header as i32));
    ctx.call_rt("__rt_map_assoc");
    ctx.emit(Instruction::LocalSet(accumulator));
  }
  ctx.emit(Instruction::LocalGet(accumulator));
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// `&map:dissoc map key ...` — remove every ordinary and spread key in order.
pub(super) fn emit_map_dissoc(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() < 2 {
    return Err("&map:dissoc expects a map and at least one key".into());
  }
  let map_evidence = infer_wasm_evidence(ctx, &args[0]);
  let receiver_is_typed_map = matches!(
    CalcitTypeAnnotation::expand_schema_alias(&map_evidence.annotation).as_ref(),
    CalcitTypeAnnotation::Map(_, _) | CalcitTypeAnnotation::StructValue(_)
  );
  if receiver_is_typed_map {
    let _ = infer_map_key_types(ctx, &args[0], "&map:dissoc")?;
  }
  let receiver = ctx.alloc_local();
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(receiver));
  if !receiver_is_typed_map {
    let is_heap = emit_is_heap_value(ctx, receiver);
    ctx.emit(Instruction::LocalGet(is_heap));
    ctx.emit(Instruction::I32Eqz);
    ctx.begin_block_if();
    ctx.emit(Instruction::Unreachable);
    ctx.emit(Instruction::End);
    ctx.emit(Instruction::LocalGet(receiver));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::I32Const(4));
    ctx.emit(Instruction::I32Sub);
    ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
    ctx.emit(Instruction::I32Const(*ctx.tag_index.get("map").ok_or("map tag not found")? as i32));
    ctx.emit(Instruction::I32Ne);
    ctx.begin_block_if();
    ctx.emit(Instruction::Unreachable);
    ctx.emit(Instruction::End);
  }
  let accumulator = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(receiver));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(accumulator));
  let key_count = ctx.alloc_i32(0);
  let mut arguments = args[1..].iter();
  while let Some(argument) = arguments.next() {
    if matches!(argument, Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      let spread = arguments
        .next()
        .filter(|argument| !matches!(argument, Calcit::Syntax(CalcitSyntax::ArgSpread, _)))
        .ok_or("&map:dissoc expects a List after &")?;
      let spread_ev = infer_wasm_evidence(ctx, spread);
      let spread_ty = infer_wasm_static_type(ctx, spread).map(|ty| CalcitTypeAnnotation::expand_schema_alias(&ty));
      let spread_is_typed_list = matches!(spread_ty.as_deref(), Some(CalcitTypeAnnotation::List(_)));
      let spread_boxed = sets::set_evidence_is_open_boxed(&spread_ev);
      let map_keys_boxed = map_evidence_keys_are_open_boxed(&map_evidence);
      if receiver_is_typed_map && let Some(CalcitTypeAnnotation::List(elem_ty)) = spread_ty.as_deref() {
        let elem_ty = normalize_map_key_type(elem_ty);
        if !matches!(
          elem_ty.as_ref(),
          CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::TypeSlot(_)
        ) {
          let map_key_types = infer_map_key_types(ctx, &args[0], "&map:dissoc")?;
          if !spread_boxed && sets::set_comparison_can_erase_kind(&elem_ty, &elem_ty, 0) {
            return Err(format!(
              "E_WASM_SET_ELEMENT_KIND: &map:dissoc requires statically non-colliding key types in the current scalar ABI, found `{}`",
              elem_ty.to_brief_string()
            ));
          }
          if !map_keys_boxed && !spread_boxed {
            for map_key_ty in &map_key_types {
              if sets::set_comparison_can_erase_kind(map_key_ty, &elem_ty, 0)
                && !matches!(
                  (proven_disjoint_value_kind(map_key_ty), proven_disjoint_value_kind(&elem_ty)),
                  (Some(left_kind), Some(right_kind)) if left_kind != right_kind
                )
              {
                return Err(format!(
                  "E_WASM_SET_ELEMENT_KIND: &map:dissoc cannot compare Map key type `{}` with spread key `{}` in the current scalar ABI",
                  map_key_ty.to_brief_string(),
                  elem_ty.to_brief_string()
                ));
              }
            }
          }
        }
      }
      let value = ctx.alloc_local();
      emit_expr(ctx, spread)?;
      ctx.emit(Instruction::LocalSet(value));
      if !spread_is_typed_list {
        // Open values must prove their runtime List representation before any
        // pointer conversion or count/element load. Keep the typed fast path.
        let is_heap = emit_is_heap_value(ctx, value);
        ctx.emit(Instruction::LocalGet(is_heap));
        ctx.emit(Instruction::I32Eqz);
        ctx.begin_block_if();
        ctx.emit(Instruction::Unreachable);
        ctx.emit(Instruction::End);
        ctx.emit(Instruction::LocalGet(value));
        ctx.emit(Instruction::I32TruncF64U);
        ctx.emit(Instruction::I32Const(4));
        ctx.emit(Instruction::I32Sub);
        ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
        ctx.emit(Instruction::I32Const(*ctx.tag_index.get("list").ok_or("list tag not found")? as i32));
        ctx.emit(Instruction::I32Ne);
        ctx.begin_block_if();
        ctx.emit(Instruction::Unreachable);
        ctx.emit(Instruction::End);
      }
      let list = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(value));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::LocalSet(list));
      let spread_elem_desc = emit_load_container_kind_i32(ctx, list);
      let count = emit_load_container_count_i32(ctx, list);
      let index = ctx.alloc_i32(0);
      ctx.begin_block();
      ctx.begin_loop();
      ctx.loop_exit_if_ge(index, count);
      let key = ctx.alloc_local();
      ctx.emit(Instruction::LocalGet(list));
      ctx.emit(Instruction::LocalGet(index));
      ctx.emit(Instruction::I32Const(8));
      ctx.emit(Instruction::I32Mul);
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::F64Load(mem_arg_f64(8)));
      ctx.emit(Instruction::LocalSet(key));
      if ctx.has_boxed_json_scalars
        && !spread_boxed
        && matches!(spread_ty.as_deref(), Some(CalcitTypeAnnotation::List(elem)) if matches!(normalize_map_key_type(elem).as_ref(), CalcitTypeAnnotation::Bool))
      {
        emit_value_is_truthy_i32(ctx, key);
        ctx.emit(Instruction::F64ConvertI32U);
        ctx.emit(Instruction::LocalSet(key));
      }
      emit_map_dissoc_key_desc(ctx, accumulator, key, spread_elem_desc);
      ctx.i32_inc(index);
      ctx.i32_inc(key_count);
      ctx.emit(Instruction::Br(0));
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::End);
    } else {
      let statically_disjoint = if receiver_is_typed_map {
        check_map_key_lookup_types(ctx, &args[0], argument, "&map:dissoc")?
      } else {
        false
      };
      let key = ctx.alloc_local();
      emit_map_key(ctx, argument)?;
      ctx.emit(Instruction::LocalSet(key));
      let key_desc_val = heap::emit_normalize_expr_slot_desc(ctx, argument, key) as i32;
      let key_desc = ctx.alloc_i32(key_desc_val);
      if !statically_disjoint {
        emit_map_dissoc_key_desc(ctx, accumulator, key, key_desc);
      }
      ctx.i32_inc(key_count);
    }
  }
  // An empty spread cannot satisfy the proc's minimum one-key contract.
  ctx.emit(Instruction::LocalGet(key_count));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.ptr_to_f64(accumulator);
  Ok(())
}

fn emit_map_dissoc_key_desc(ctx: &mut WasmGenCtx, accumulator: u32, key: u32, key_desc: u32) {
  ctx.emit(Instruction::LocalGet(accumulator));
  ctx.emit(Instruction::LocalGet(key));
  ctx.emit(Instruction::LocalGet(key_desc));
  ctx.call_rt("__rt_map_dissoc_typed");
  ctx.emit(Instruction::LocalSet(accumulator));
}

/// `to-pairs map` — convert map to list of 2-element lists.
pub(super) fn emit_map_to_pairs(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "to-pairs")?;
  emit_map_to_pair_list(ctx, args, "set")
}

/// `&map:to-list map` — convert map to list of `[key, value]` pairs.
pub(super) fn emit_map_to_list(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&map:to-list")?;
  emit_map_to_pair_list(ctx, args, "list")
}

/// `&map:keys m` — set of all keys in the map (unordered).
pub(super) fn emit_map_keys(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&map:keys")?;
  let map_ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let count = emit_load_container_count_i32(ctx, map_ptr);
  let kv_kind = emit_load_container_kind_i32(ctx, map_ptr);
  let (key_kind, _) = emit_extract_kv_kinds(ctx, kv_kind);
  let flat_ptr = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", map_ptr);

  let ts = ctx.i32_offset(count, 1);
  let dst = emit_alloc_typed_container_dyn(ctx, count, ts, "set", key_kind);

  let i = ctx.alloc_i32(0);
  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i, count);
  // dst[8 + i*8] = flat_ptr[8 + i*16]  (keys)
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(flat_ptr));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  ctx.i32_inc(i);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.ptr_to_f64(dst);
  Ok(())
}

/// `&map:vals m` — list of all values in the map (unordered).
pub(super) fn emit_map_vals(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 1 {
    return Err("&map:vals expects 1 arg".into());
  }
  let map_ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let count = emit_load_container_count_i32(ctx, map_ptr);
  let kv_kind = emit_load_container_kind_i32(ctx, map_ptr);
  let (_, val_kind) = emit_extract_kv_kinds(ctx, kv_kind);
  let flat_ptr = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", map_ptr);

  let ts = ctx.i32_offset(count, 1);
  let dst = emit_alloc_typed_container_dyn(ctx, count, ts, "list", val_kind);

  let i = ctx.alloc_i32(0);
  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i, count);
  // dst[8 + i*8] = flat_ptr[16 + i*16]  (values are at key+8)
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(flat_ptr));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  ctx.i32_inc(i);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.ptr_to_f64(dst);
  Ok(())
}

/// Shared implementation: convert a map to a list/set of `[key, value]` pairs.
pub(super) fn emit_map_to_pair_list(ctx: &mut WasmGenCtx, args: &[Calcit], outer_tag: &str) -> Result<(), String> {
  let ev = infer_wasm_evidence(ctx, &args[0]);
  let box_entries = ev.storage == OpenStorage::Boxed || ev.storage.map_has_boxed_values();
  let map_ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let pairs = emit_map_pair_collection_with_boxing(ctx, map_ptr, outer_tag, box_entries);
  ctx.ptr_to_f64(pairs);
  Ok(())
}

pub(super) fn emit_map_pair_collection(ctx: &mut WasmGenCtx, map_ptr: u32, outer_tag: &str) -> u32 {
  emit_map_pair_collection_with_boxing(ctx, map_ptr, outer_tag, false)
}

pub(super) fn emit_map_pair_collection_with_boxing(ctx: &mut WasmGenCtx, map_ptr: u32, outer_tag: &str, box_entries: bool) -> u32 {
  let count = emit_load_container_count_i32(ctx, map_ptr);
  let kv_kind = emit_load_container_kind_i32(ctx, map_ptr);
  let (k_kind, v_kind) = emit_extract_kv_kinds(ctx, kv_kind);
  let pair_elem_kind = if box_entries {
    ctx.alloc_i32(heap::pack_slot_desc(ContainerSlotKind::DynamicBoxed, true, heap::ScalarKindTag::Unknown) as i32)
  } else {
    let joined_pair_desc = emit_join_slot_kind_i32(ctx, k_kind, v_kind);
    // Map pairs `[k, v]` keep unboxed slot representations for closed tuple consumers;
    // clear STRICT_BOXED unless both key and value are already heap pointers / STRICT_BOXED.
    let pair_elem_kind = ctx.alloc_local_typed(ValType::I32);
    let k_raw_kind = emit_mask_slot_kind_i32(ctx, k_kind);
    let v_raw_kind = emit_mask_slot_kind_i32(ctx, v_kind);
    ctx.emit(Instruction::LocalGet(joined_pair_desc));
    ctx.emit(Instruction::I32Const(heap::ELEM_STRICT_BOXED_FLAG as i32));
    ctx.emit(Instruction::I32And);
    ctx.emit(Instruction::LocalGet(k_raw_kind));
    ctx.emit(Instruction::I32Const(ContainerSlotKind::PureScalar as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::LocalGet(v_raw_kind));
    ctx.emit(Instruction::I32Const(ContainerSlotKind::PureScalar as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::I32Or);
    ctx.emit(Instruction::I32And);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
    ctx.emit(Instruction::I32Const(ContainerSlotKind::DynamicBoxed as i32));
    ctx.emit(Instruction::Else);
    ctx.emit(Instruction::LocalGet(joined_pair_desc));
    ctx.emit(Instruction::End);
    ctx.emit(Instruction::LocalSet(pair_elem_kind));
    pair_elem_kind
  };
  let flat_ptr = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", map_ptr);

  // Outer list/set: `[count:u32 @ 0][ExactHeapPtr:u32 @ 4]`, `[pair_ptr_0, ...]`
  let outer_ts = ctx.i32_offset(count, 1);
  let outer_kind = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
  ctx.emit(Instruction::I32Const(ContainerSlotKind::EmptyUntyped as i32));
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::I32Const(ContainerSlotKind::ExactHeapPtr as i32));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalSet(outer_kind));
  let outer = emit_alloc_typed_container_dyn(ctx, count, outer_ts, outer_tag, outer_kind);

  // Loop: for each entry, create a 2-element list [key, value]
  let i = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();

  ctx.loop_exit_if_ge(i, count);

  // Allocate pair: [count=2:u32 @ 0][pair_elem_kind:u32 @ 4][key:f64 @ 8][value:f64 @ 16] = 24 bytes
  let pair = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, 24, pair, "list");
  ctx.emit(Instruction::LocalGet(pair));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalGet(pair));
  ctx.emit(Instruction::LocalGet(pair_elem_kind));
  ctx.emit(Instruction::I32Store(mem_arg_i32(4)));

  // Load key from map: map_ptr + 8 + i*16
  let pair_k = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(flat_ptr));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(pair_k));
  if box_entries {
    heap::emit_box_if_pure_scalar_with_desc(ctx, pair_k, k_kind);
  }
  ctx.emit(Instruction::LocalGet(pair));
  ctx.emit(Instruction::LocalGet(pair_k));
  ctx.emit(Instruction::F64Store(mem_arg_f64(8)));

  // Load value from map: map_ptr + 16 + i*16
  let pair_v = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(flat_ptr));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(pair_v));
  if box_entries {
    heap::emit_box_if_pure_scalar_with_desc(ctx, pair_v, v_kind);
  }
  ctx.emit(Instruction::LocalGet(pair));
  ctx.emit(Instruction::LocalGet(pair_v));
  ctx.emit(Instruction::F64Store(mem_arg_f64(16)));

  // Store pair ptr in outer list: outer[8 + i*8]
  ctx.emit(Instruction::LocalGet(outer));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.ptr_to_f64(pair);
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));

  ctx.i32_inc(i);
  ctx.emit(Instruction::Br(0));

  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  outer
}

/// `&merge a b` — map merge where keys from `b` override keys from `a`.
pub(super) fn emit_map_merge(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 2 {
    return Err("&merge expects 2 args".into());
  }
  check_map_pair_key_types(ctx, &args[0], &args[1], "&merge")?;
  emit_merged_maps(ctx, args)
}

#[derive(Clone, Copy)]
enum MergeBoxMode {
  None,
  Always(&'static str),
  IfNotStrictBoxed(&'static str),
}

fn merged_value_box_kind(value: &WasmTypeEvidence) -> Result<MergeBoxMode, String> {
  if value.storage.map_has_boxed_values() || value.storage == OpenStorage::Boxed {
    return Ok(MergeBoxMode::None);
  }
  if let CalcitTypeAnnotation::Map(_, item) = expand_wasm_value_type(&value.annotation).as_ref() {
    let item = expand_wasm_value_type(item);
    if matches!(*item, CalcitTypeAnnotation::Never) || is_proven_non_scalar_heap_type(&item) {
      return Ok(MergeBoxMode::None);
    }
    if let Some(kind) = proven_scalar_kind(&item) {
      return match &value.storage {
        OpenStorage::MapValues(s) if **s == OpenStorage::RawScalar => Ok(MergeBoxMode::Always(kind)),
        // Closed scalar maps with `Unspecified` storage (such as parameters) hold raw
        // scalars unless their runtime header carries `ELEM_STRICT_BOXED_FLAG`.
        OpenStorage::Unspecified => Ok(MergeBoxMode::IfNotStrictBoxed(kind)),
        _ => Err("E_WASM_NIL_TYPE_EVIDENCE: cannot merge open Map values without a proven input representation".into()),
      };
    }
  }
  Err("E_WASM_NIL_TYPE_EVIDENCE: cannot merge open Map values without a proven input representation".into())
}

fn emit_merge_box_entry_val(ctx: &mut WasmGenCtx, val_local: u32, src_v_kind: u32, out_v: u32, mode: MergeBoxMode) {
  match mode {
    MergeBoxMode::Always(kind) => {
      lists::box_open_scalar(ctx, val_local, kind);
      ctx.emit(Instruction::LocalSet(val_local));
    }
    MergeBoxMode::IfNotStrictBoxed(kind) => {
      ctx.emit(Instruction::LocalGet(src_v_kind));
      ctx.emit(Instruction::I32Const(heap::ELEM_STRICT_BOXED_FLAG as i32));
      ctx.emit(Instruction::I32And);
      ctx.emit(Instruction::I32Eqz);
      ctx.begin_block_if();
      lists::box_open_scalar(ctx, val_local, kind);
      ctx.emit(Instruction::LocalSet(val_local));
      ctx.emit(Instruction::End);
    }
    MergeBoxMode::None => {
      heap::emit_maybe_box_elem_for_target_desc(ctx, val_local, src_v_kind, out_v);
    }
  }
}

fn emit_merged_maps(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  let values = args.iter().map(|arg| infer_wasm_evidence(ctx, arg)).collect::<Vec<_>>();
  let boxed = values
    .iter()
    .any(|v| v.storage.map_has_boxed_values() || v.storage == OpenStorage::Boxed);
  let box_kind = |value: &WasmTypeEvidence| {
    if boxed {
      merged_value_box_kind(value)
    } else {
      Ok(MergeBoxMode::None)
    }
  };
  let mut acc = emit_ptr_to_i32(ctx, &args[0])?;
  let mut left = box_kind(&values[0])?;
  for (arg, value) in args[1..].iter().zip(&values[1..]) {
    let rhs = emit_ptr_to_i32(ctx, arg)?;
    acc = emit_map_merge_from_ptrs(ctx, acc, rhs, boxed, left, box_kind(value)?);
    left = MergeBoxMode::None;
  }
  ctx.ptr_to_f64(acc);
  Ok(())
}

fn emit_map_merge_from_ptrs(ctx: &mut WasmGenCtx, a: u32, b: u32, boxed: bool, left: MergeBoxMode, right: MergeBoxMode) -> u32 {
  let a_count = emit_load_container_count_i32(ctx, a);
  let a_kv = emit_load_container_kind_i32(ctx, a);
  let a_flat = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", a);
  let b_count = emit_load_container_count_i32(ctx, b);
  let b_kv = emit_load_container_kind_i32(ctx, b);
  let (ak_kind, av_kind) = emit_extract_kv_kinds(ctx, a_kv);
  let (bk_kind, bv_kind) = emit_extract_kv_kinds(ctx, b_kv);
  let out_k = emit_join_slot_kind_i32(ctx, ak_kind, bk_kind);
  let out_v = if boxed {
    ctx.alloc_i32(heap::pack_slot_desc(ContainerSlotKind::DynamicBoxed, true, heap::ScalarKindTag::Unknown) as i32)
  } else {
    emit_join_slot_kind_i32(ctx, av_kind, bv_kind)
  };
  let out_kv = emit_pack_kv_kinds(ctx, out_k, out_v);
  let b_flat = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", b);

  // Over-allocate: at most a_count + b_count entries.
  let max_count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(a_count));
  ctx.emit(Instruction::LocalGet(b_count));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(max_count));

  let total_slots = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(max_count));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(total_slots));
  let dst_root = emit_alloc_typed_container_dyn(ctx, max_count, total_slots, "map", out_kv);

  let write_idx = ctx.alloc_i32(0);

  // Copy all entries from a into dst flat buffer.
  let ai = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(ai, a_count);

  let ak = ctx.alloc_local();
  let av = ctx.alloc_local();
  let a_addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(a_flat));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(ai));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalTee(a_addr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(ak));
  ctx.emit(Instruction::LocalGet(a_addr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(8)));
  ctx.emit(Instruction::LocalSet(av));
  emit_merge_box_entry_val(ctx, av, av_kind, out_v, left);
  heap::emit_maybe_box_elem_for_target_desc(ctx, ak, ak_kind, out_k);

  let out_addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(dst_root));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(write_idx));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(out_addr));
  ctx.emit(Instruction::LocalGet(out_addr));
  ctx.emit(Instruction::LocalGet(ak));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(out_addr));
  ctx.emit(Instruction::LocalGet(av));
  ctx.emit(Instruction::F64Store(mem_arg_f64(8)));
  ctx.i32_inc(write_idx);

  ctx.i32_inc(ai);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // Merge entries from b: override existing key, otherwise append.
  let bi = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(bi, b_count);

  let bk = ctx.alloc_local();
  let bv = ctx.alloc_local();
  let b_addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(b_flat));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(bi));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalTee(b_addr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(bk));
  ctx.emit(Instruction::LocalGet(b_addr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(8)));
  ctx.emit(Instruction::LocalSet(bv));
  emit_merge_box_entry_val(ctx, bv, bv_kind, out_v, right);
  heap::emit_maybe_box_elem_for_target_desc(ctx, bk, bk_kind, out_k);

  let found = ctx.alloc_i32(0);
  let di = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  // Each key occurs once in b. Only the original entries from a can match.
  ctx.loop_exit_if_ge(di, a_count);

  let d_addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(dst_root));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(di));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalTee(d_addr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(bk));
  emit_map_pair_key_equal(ctx, out_k, out_k);
  ctx.begin_block_if();
  // Override value for existing key.
  ctx.emit(Instruction::LocalGet(d_addr));
  ctx.emit(Instruction::LocalGet(bv));
  ctx.emit(Instruction::F64Store(mem_arg_f64(8)));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::LocalSet(found));
  ctx.emit(Instruction::Br(2));
  ctx.emit(Instruction::End);

  ctx.i32_inc(di);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // If key not found, append pair.
  ctx.emit(Instruction::LocalGet(found));
  ctx.emit(Instruction::I32Eqz);
  ctx.begin_block_if();
  {
    let out_addr = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(dst_root));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalGet(write_idx));
    ctx.emit(Instruction::I32Const(16));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalSet(out_addr));
    ctx.emit(Instruction::LocalGet(out_addr));
    ctx.emit(Instruction::LocalGet(bk));
    ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
    ctx.emit(Instruction::LocalGet(out_addr));
    ctx.emit(Instruction::LocalGet(bv));
    ctx.emit(Instruction::F64Store(mem_arg_f64(8)));
    ctx.i32_inc(write_idx);
  }
  ctx.emit(Instruction::End);

  ctx.i32_inc(bi);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // Patch actual count and convert flat map back to runtime map.
  ctx.emit(Instruction::LocalGet(dst_root));
  ctx.emit(Instruction::LocalGet(write_idx));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));

  emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_from_flat", dst_root)
}

/// `calcit.core/merge x0 & xs` — variadic map merge.
pub(super) fn emit_map_merge_variadic(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.is_empty() {
    return Err("merge expects at least 1 arg".into());
  }
  if args.len() == 1 {
    let _ = infer_map_key_types(ctx, &args[0], "merge")?;
    return emit_expr(ctx, &args[0]);
  }
  let mut all_keys = infer_map_key_types(ctx, &args[0], "merge")?;
  let mut any_open_boxed = map_evidence_keys_are_open_boxed(&infer_wasm_evidence(ctx, &args[0]));
  for arg in &args[1..] {
    let right_keys = infer_map_key_types(ctx, arg, "merge")?;
    let right_boxed = map_evidence_keys_are_open_boxed(&infer_wasm_evidence(ctx, arg));
    if any_open_boxed || right_boxed {
      any_open_boxed = true;
      continue;
    }
    for left in &all_keys {
      for right in &right_keys {
        if sets::set_comparison_can_erase_kind(left, right, 0) && !sets::are_disjoint_number_and_heap_types(left, right) {
          return Err(format!(
            "E_WASM_SET_ELEMENT_KIND: merge cannot combine Map key types `{}` and `{}` in the current scalar ABI",
            left.to_brief_string(),
            right.to_brief_string()
          ));
        }
      }
    }
    all_keys.extend(right_keys);
  }
  emit_merged_maps(ctx, args)
}

/// `&map:diff-new a b` — map of entries in `a` whose keys are NOT in `b`.
/// Matches interpreter semantics: starts from `a` (args[0]) and removes keys present in `b` (args[1]).
pub(super) fn emit_map_diff_new(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 2 {
    return Err("&map:diff-new expects 2 args".into());
  }
  check_map_pair_key_types(ctx, &args[0], &args[1], "&map:diff-new")?;
  // `&map:diff-new a b` returns entries in `a` (args[0]) whose keys are not in `b` (args[1]).
  let a = emit_ptr_to_i32(ctx, &args[0])?;
  let a_count = emit_load_container_count_i32(ctx, a);
  let a_kv = emit_load_container_kind_i32(ctx, a);
  let a_key_kind = emit_extract_key_kind(ctx, a_kv);
  let a_flat = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", a);
  let b = emit_ptr_to_i32(ctx, &args[1])?;
  let b_count = emit_load_container_count_i32(ctx, b);
  let b_kv = emit_load_container_kind_i32(ctx, b);
  let b_key_kind = emit_extract_key_kind(ctx, b_kv);
  let b_flat = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", b);

  // Over-allocate: max is a_count entries (we iterate over a)
  let total_slots = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(a_count));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(total_slots));
  let dst_root = emit_alloc_typed_container_dyn(ctx, a_count, total_slots, "map", a_kv);

  let write_idx = ctx.alloc_i32(0);

  // Outer loop: iterate over a
  let bi = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(bi, a_count);

  // Load a[bi] key and val
  let bk = ctx.alloc_local();
  let bv = ctx.alloc_local();
  let bkv_addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(a_flat));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(bi));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalTee(bkv_addr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(bk));
  ctx.emit(Instruction::LocalGet(bkv_addr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(8)));
  ctx.emit(Instruction::LocalSet(bv));

  // Scan b for this a key
  let found_in_a = ctx.alloc_i32(0);
  let ai = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(ai, b_count);

  let akv_addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(b_flat));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(ai));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalTee(akv_addr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(bk));
  emit_map_pair_key_equal(ctx, b_key_kind, a_key_kind);
  ctx.begin_block_if();

  // a key found in b — mark and break inner loop
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::LocalSet(found_in_a));
  ctx.emit(Instruction::Br(2));
  ctx.emit(Instruction::End);

  ctx.i32_inc(ai);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // If NOT found in b, copy a[bi] kv to result
  ctx.emit(Instruction::LocalGet(found_in_a));
  ctx.emit(Instruction::I32Eqz);
  ctx.begin_block_if();
  {
    let addr = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(dst_root));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalGet(write_idx));
    ctx.emit(Instruction::I32Const(16));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalSet(addr));
    ctx.emit(Instruction::LocalGet(addr));
    ctx.emit(Instruction::LocalGet(bk));
    ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
    ctx.emit(Instruction::LocalGet(addr));
    ctx.emit(Instruction::LocalGet(bv));
    ctx.emit(Instruction::F64Store(mem_arg_f64(8)));
    ctx.i32_inc(write_idx);
  }
  ctx.emit(Instruction::End);

  // bi++
  ctx.i32_inc(bi);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // Patch actual count
  ctx.emit(Instruction::LocalGet(dst_root));
  ctx.emit(Instruction::LocalGet(write_idx));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));

  let dst = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_from_flat", dst_root);
  ctx.ptr_to_f64(dst);
  Ok(())
}

/// `&map:diff-keys a b` — set of keys in `a` that are NOT in `b`.
pub(super) fn emit_map_diff_keys(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 2 {
    return Err("&map:diff-keys expects 2 args".into());
  }
  check_map_pair_key_types(ctx, &args[0], &args[1], "&map:diff-keys")?;
  let a = emit_ptr_to_i32(ctx, &args[0])?;
  let a_count = emit_load_container_count_i32(ctx, a);
  let a_kv = emit_load_container_kind_i32(ctx, a);
  let a_key_kind = emit_extract_key_kind(ctx, a_kv);
  let a_flat = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", a);
  let b = emit_ptr_to_i32(ctx, &args[1])?;
  let b_count = emit_load_container_count_i32(ctx, b);
  let b_kv = emit_load_container_kind_i32(ctx, b);
  let b_key_kind = emit_extract_key_kind(ctx, b_kv);
  let b_flat = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", b);

  // Result is a set: over-allocate with a_count
  let total_slots = ctx.i32_offset(a_count, 1);
  let dst = emit_alloc_typed_container_dyn(ctx, a_count, total_slots, "set", a_key_kind);

  let write_idx = ctx.alloc_i32(0);

  let ai = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(ai, a_count);

  // Load a[ai] key
  let ak = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(a_flat));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(ai));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(ak));

  // Scan b for key
  let found = ctx.alloc_i32(0);
  let bi = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(bi, b_count);
  ctx.emit(Instruction::LocalGet(b_flat));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(bi));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(ak));
  emit_map_pair_key_equal(ctx, b_key_kind, a_key_kind);
  ctx.begin_block_if();
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::LocalSet(found));
  ctx.emit(Instruction::Br(2));
  ctx.emit(Instruction::End);
  ctx.i32_inc(bi);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // If NOT found in b, add key to result set
  ctx.emit(Instruction::LocalGet(found));
  ctx.emit(Instruction::I32Eqz);
  ctx.begin_block_if();
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(write_idx));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(ak));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  ctx.i32_inc(write_idx);
  ctx.emit(Instruction::End);

  // ai++
  ctx.i32_inc(ai);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // Patch actual count
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::LocalGet(write_idx));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// `&map:common-keys a b` — set of keys present in both `a` and `b`.
pub(super) fn emit_map_common_keys(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 2 {
    return Err("&map:common-keys expects 2 args".into());
  }
  check_map_pair_key_types(ctx, &args[0], &args[1], "&map:common-keys")?;
  let a = emit_ptr_to_i32(ctx, &args[0])?;
  let a_count = emit_load_container_count_i32(ctx, a);
  let a_kv = emit_load_container_kind_i32(ctx, a);
  let a_key_kind = emit_extract_key_kind(ctx, a_kv);
  let a_flat = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", a);
  let b = emit_ptr_to_i32(ctx, &args[1])?;
  let b_count = emit_load_container_count_i32(ctx, b);
  let b_kv = emit_load_container_kind_i32(ctx, b);
  let b_key_kind = emit_extract_key_kind(ctx, b_kv);
  let b_flat = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", b);

  // Result is a set: over-allocate with a_count
  let total_slots = ctx.i32_offset(a_count, 1);
  let dst = emit_alloc_typed_container_dyn(ctx, a_count, total_slots, "set", a_key_kind);

  let write_idx = ctx.alloc_i32(0);

  let ai = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(ai, a_count);

  // Load a[ai] key
  let ak = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(a_flat));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(ai));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(ak));

  // Scan b for key
  let found = ctx.alloc_i32(0);
  let bi = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(bi, b_count);
  ctx.emit(Instruction::LocalGet(b_flat));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(bi));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(ak));
  emit_map_pair_key_equal(ctx, b_key_kind, a_key_kind);
  ctx.begin_block_if();
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::LocalSet(found));
  ctx.emit(Instruction::Br(2));
  ctx.emit(Instruction::End);
  ctx.i32_inc(bi);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // If found in b, add key to result set
  ctx.emit(Instruction::LocalGet(found));
  ctx.begin_block_if();
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(write_idx));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(ak));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  ctx.i32_inc(write_idx);
  ctx.emit(Instruction::End);

  // ai++
  ctx.i32_inc(ai);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // Patch actual count
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::LocalGet(write_idx));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// Nil is zero and every interned Tag is nonzero. This discriminator is valid
/// only for a key domain proven to consist entirely of these two kinds.
pub(super) fn diff_keys_are_nil_and_tag(ev: &WasmTypeEvidence) -> bool {
  ev.set_member_types.as_ref().is_some_and(|keys| {
    let mut nil = false;
    let mut tag = false;
    for key in keys {
      match normalize_map_key_type(key).as_ref() {
        CalcitTypeAnnotation::Nil => nil = true,
        CalcitTypeAnnotation::Tag => tag = true,
        _ => return false,
      }
    }
    nil && tag
  })
}

/// `&map:diff-triple a b` — single-pass diff returning `[drop-keys new-diff common-triples]`.
/// - drop-keys: set of keys in `a` NOT in `b`
/// - new-diff: map of entries in `b` NOT in `a`
/// - common-triples: list of `[k va vb]` for keys present in both
pub(super) fn emit_map_diff_triple(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 2 {
    return Err("&map:diff-triple expects 2 args".into());
  }
  check_map_pair_key_types(ctx, &args[0], &args[1], "&map:diff-triple")?;
  let a = emit_ptr_to_i32(ctx, &args[0])?;
  let a_count = emit_load_container_count_i32(ctx, a);
  let a_kv = emit_load_container_kind_i32(ctx, a);
  let (a_key_kind, a_val_kind) = emit_extract_kv_kinds(ctx, a_kv);
  let a_flat = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", a);
  let b = emit_ptr_to_i32(ctx, &args[1])?;
  let b_count = emit_load_container_count_i32(ctx, b);
  let b_kv = emit_load_container_kind_i32(ctx, b);
  let (b_key_kind, b_val_kind) = emit_extract_kv_kinds(ctx, b_kv);
  let b_flat = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", b);
  let val_joined = emit_join_slot_kind_i32(ctx, a_val_kind, b_val_kind);
  let a_ev = infer_wasm_evidence(ctx, &args[0]);
  let b_ev = infer_wasm_evidence(ctx, &args[1]);
  let a_key_boxed = a_ev.storage == OpenStorage::Boxed;
  let box_common_key = a_key_boxed || diff_keys_are_nil_and_tag(&a_ev);
  let box_a_val = a_ev.storage == OpenStorage::Boxed || a_ev.storage.map_has_boxed_values();
  let box_b_val = b_ev.storage == OpenStorage::Boxed || b_ev.storage.map_has_boxed_values();
  let common_key_kind = if box_common_key {
    ctx.alloc_i32(ContainerSlotKind::ExactHeapPtr as i32)
  } else {
    a_key_kind
  };
  let triple_kv_joined = ctx.alloc_local_typed(ValType::I32);
  if box_common_key && box_a_val && box_b_val {
    ctx.emit(Instruction::I32Const(
      (ContainerSlotKind::DynamicBoxed as u32 | heap::ELEM_STRICT_BOXED_FLAG) as i32,
    ));
    ctx.emit(Instruction::LocalSet(triple_kv_joined));
  } else {
    let joined_triple_desc = emit_join_slot_kind_i32(ctx, common_key_kind, val_joined);
    // Keep fixed [k, va, vb] triples unstrict when mixing raw PureScalar and other kinds.
    let ck_raw = emit_mask_slot_kind_i32(ctx, common_key_kind);
    let vj_raw = emit_mask_slot_kind_i32(ctx, val_joined);
    ctx.emit(Instruction::LocalGet(joined_triple_desc));
    ctx.emit(Instruction::I32Const(heap::ELEM_STRICT_BOXED_FLAG as i32));
    ctx.emit(Instruction::I32And);
    ctx.emit(Instruction::LocalGet(ck_raw));
    ctx.emit(Instruction::I32Const(ContainerSlotKind::PureScalar as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::LocalGet(vj_raw));
    ctx.emit(Instruction::I32Const(ContainerSlotKind::PureScalar as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::I32Or);
    ctx.emit(Instruction::I32And);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::I32)));
    ctx.emit(Instruction::I32Const(ContainerSlotKind::DynamicBoxed as i32));
    ctx.emit(Instruction::Else);
    ctx.emit(Instruction::LocalGet(joined_triple_desc));
    ctx.emit(Instruction::End);
    ctx.emit(Instruction::LocalSet(triple_kv_joined));
  }

  // --- Allocate result buffers (over-allocated) ---

  // drop_keys: set with up to a_count entries
  let drop_slots = ctx.i32_offset(a_count, 1);
  let drop_keys = emit_alloc_typed_container_dyn(ctx, a_count, drop_slots, "set", a_key_kind);
  let drop_write = ctx.alloc_i32(0);

  // common_triples: list with up to a_count entries (each entry is a [k,va,vb] list ptr)
  let common_slots = ctx.i32_offset(a_count, 1);
  let common_list = emit_alloc_typed_container(ctx, a_count, common_slots, "list", ContainerSlotKind::ExactHeapPtr as u32);
  let common_write = ctx.alloc_i32(0);

  // new_diff: map flat with up to b_count entries
  let new_diff_slots = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(b_count));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(new_diff_slots));
  let new_diff_flat = emit_alloc_typed_container_dyn(ctx, b_count, new_diff_slots, "map", b_kv);
  let new_diff_write = ctx.alloc_i32(0);

  // --- Pass 1: iterate over a ---
  let ai = ctx.alloc_i32(0);
  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(ai, a_count);

  let ak = ctx.alloc_local(); // f64
  let av = ctx.alloc_local(); // f64
  let akv_addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(a_flat));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(ai));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalTee(akv_addr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(ak));
  ctx.emit(Instruction::LocalGet(akv_addr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(8)));
  ctx.emit(Instruction::LocalSet(av));

  // Scan b for ak
  let found_in_b = ctx.alloc_i32(0);
  let found_bv = ctx.alloc_local(); // f64
  let bi_inner = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(bi_inner, b_count);

  let bkv_addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(b_flat));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(bi_inner));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalTee(bkv_addr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(ak));
  emit_map_pair_key_equal(ctx, b_key_kind, a_key_kind);
  ctx.begin_block_if();
  ctx.emit(Instruction::LocalGet(bkv_addr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(8)));
  ctx.emit(Instruction::LocalSet(found_bv));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::LocalSet(found_in_b));
  ctx.emit(Instruction::Br(2));
  ctx.emit(Instruction::End);

  ctx.i32_inc(bi_inner);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // Branch: found in b → common triple; not found → drop key
  ctx.emit(Instruction::LocalGet(found_in_b));
  ctx.begin_block_if();
  {
    // Allocate a 3-element list [ak, av, found_bv] inline (32 bytes = 4 * 8)
    let triple_ptr = ctx.alloc_local_typed(ValType::I32);
    emit_bump_alloc(ctx, 32, triple_ptr, "list");
    // [count=3:u32 @ 0][triple_kv_joined:u32 @ 4]
    ctx.emit(Instruction::LocalGet(triple_ptr));
    ctx.emit(Instruction::I32Const(3));
    ctx.emit(Instruction::I32Store(mem_arg_i32(0)));
    ctx.emit(Instruction::LocalGet(triple_ptr));
    ctx.emit(Instruction::LocalGet(triple_kv_joined));
    ctx.emit(Instruction::I32Store(mem_arg_i32(4)));
    // Keep the raw key for map lookup and preserve its kind in the escaping row.
    ctx.emit(Instruction::LocalGet(triple_ptr));
    if a_key_boxed {
      heap::emit_box_if_pure_scalar_with_desc(ctx, ak, a_key_kind);
      ctx.emit(Instruction::LocalGet(ak));
    } else if box_common_key {
      ctx.emit(Instruction::LocalGet(ak));
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::F64Eq);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
      lists::box_open_scalar(ctx, ak, "nil");
      ctx.emit(Instruction::Else);
      lists::box_open_scalar(ctx, ak, "tag");
      ctx.emit(Instruction::End);
    } else {
      ctx.emit(Instruction::LocalGet(ak));
    }
    ctx.emit(Instruction::F64Store(mem_arg_f64(8)));
    // elem 1 = av
    if box_a_val {
      heap::emit_box_if_pure_scalar_with_desc(ctx, av, a_val_kind);
    }
    ctx.emit(Instruction::LocalGet(triple_ptr));
    ctx.emit(Instruction::LocalGet(av));
    ctx.emit(Instruction::F64Store(mem_arg_f64(16)));
    // elem 2 = found_bv
    if box_b_val {
      heap::emit_box_if_pure_scalar_with_desc(ctx, found_bv, b_val_kind);
    }
    ctx.emit(Instruction::LocalGet(triple_ptr));
    ctx.emit(Instruction::LocalGet(found_bv));
    ctx.emit(Instruction::F64Store(mem_arg_f64(24)));

    // Store ptr into common_list[8 + common_write * 8]
    let slot_addr = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(common_list));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalGet(common_write));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalSet(slot_addr));
    ctx.emit(Instruction::LocalGet(slot_addr));
    ctx.ptr_to_f64(triple_ptr);
    ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
    ctx.i32_inc(common_write);
  }
  ctx.emit(Instruction::Else);
  {
    // Add ak to drop_keys set at [8 + drop_write * 8]
    let slot_addr = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(drop_keys));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalGet(drop_write));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalSet(slot_addr));
    ctx.emit(Instruction::LocalGet(slot_addr));
    ctx.emit(Instruction::LocalGet(ak));
    ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
    ctx.i32_inc(drop_write);
  }
  ctx.emit(Instruction::End);

  ctx.i32_inc(ai);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // Patch drop_keys count
  ctx.emit(Instruction::LocalGet(drop_keys));
  ctx.emit(Instruction::LocalGet(drop_write));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));

  // Patch common_list count
  ctx.emit(Instruction::LocalGet(common_list));
  ctx.emit(Instruction::LocalGet(common_write));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));

  // --- Pass 2: iterate over b, collect keys not in a → new_diff ---
  let bi = ctx.alloc_i32(0);
  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(bi, b_count);

  let bk = ctx.alloc_local(); // f64
  let bv = ctx.alloc_local(); // f64
  let bkv_addr2 = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(b_flat));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(bi));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalTee(bkv_addr2));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(bk));
  ctx.emit(Instruction::LocalGet(bkv_addr2));
  ctx.emit(Instruction::F64Load(mem_arg_f64(8)));
  ctx.emit(Instruction::LocalSet(bv));

  // Scan a for bk
  let found_in_a = ctx.alloc_i32(0);
  let ai_inner = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(ai_inner, a_count);

  ctx.emit(Instruction::LocalGet(a_flat));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(ai_inner));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(bk));
  emit_map_pair_key_equal(ctx, a_key_kind, b_key_kind);
  ctx.begin_block_if();
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::LocalSet(found_in_a));
  ctx.emit(Instruction::Br(2));
  ctx.emit(Instruction::End);

  ctx.i32_inc(ai_inner);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // If NOT found in a, add (bk, bv) to new_diff_flat
  ctx.emit(Instruction::LocalGet(found_in_a));
  ctx.emit(Instruction::I32Eqz);
  ctx.begin_block_if();
  {
    let kv_addr = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(new_diff_flat));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalGet(new_diff_write));
    ctx.emit(Instruction::I32Const(16));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalSet(kv_addr));
    ctx.emit(Instruction::LocalGet(kv_addr));
    ctx.emit(Instruction::LocalGet(bk));
    ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
    ctx.emit(Instruction::LocalGet(kv_addr));
    ctx.emit(Instruction::LocalGet(bv));
    ctx.emit(Instruction::F64Store(mem_arg_f64(8)));
    ctx.i32_inc(new_diff_write);
  }
  ctx.emit(Instruction::End);

  ctx.i32_inc(bi);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // Patch new_diff_flat count
  ctx.emit(Instruction::LocalGet(new_diff_flat));
  ctx.emit(Instruction::LocalGet(new_diff_write));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));

  // Convert flat map to proper map
  let new_diff_map = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_from_flat", new_diff_flat);

  // --- Build outer result list [drop_keys, new_diff_map, common_list] ---
  let result_ptr = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, 32, result_ptr, "list"); // 4 * 8 = 32 bytes
  ctx.emit(Instruction::LocalGet(result_ptr));
  ctx.emit(Instruction::I32Const(3));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalGet(result_ptr));
  ctx.emit(Instruction::I32Const(ContainerSlotKind::ExactHeapPtr as i32));
  ctx.emit(Instruction::I32Store(mem_arg_i32(4)));
  ctx.emit(Instruction::LocalGet(result_ptr));
  ctx.ptr_to_f64(drop_keys);
  ctx.emit(Instruction::F64Store(mem_arg_f64(8)));
  ctx.emit(Instruction::LocalGet(result_ptr));
  ctx.ptr_to_f64(new_diff_map);
  ctx.emit(Instruction::F64Store(mem_arg_f64(16)));
  ctx.emit(Instruction::LocalGet(result_ptr));
  ctx.ptr_to_f64(common_list);
  ctx.emit(Instruction::F64Store(mem_arg_f64(24)));

  ctx.ptr_to_f64(result_ptr);
  Ok(())
}

/// `&map:destruct map` returns MapDestruct with separate key, value and remainder payloads.
pub(super) fn emit_map_destruct(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 1 {
    return Err("&map:destruct expects 1 arg".into());
  }
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let count = emit_load_container_count_i32(ctx, src);

  let result = ctx.alloc_local();

  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32Eqz);
  ctx.begin_block_if();
  // Empty map -> MapDestruct :none.
  emit_core_enum(ctx, "MapDestruct", "none", &[])?;
  ctx.emit(Instruction::LocalSet(result));
  ctx.emit(Instruction::Else);
  {
    // Linearize to get flat [k0,v0,k1,v1,...] starting at flat+8
    let flat = emit_runtime_lookup_i32_to_i32(ctx, "__rt_map_linearize", src);

    let key0 = ctx.alloc_local();
    let val0 = ctx.alloc_local();

    // key0 = flat[8 + 0*16] (first key in linearized array)
    ctx.emit(Instruction::LocalGet(flat));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
    ctx.emit(Instruction::LocalSet(key0));

    // val0 = flat[8 + 0*16 + 8]
    ctx.emit(Instruction::LocalGet(flat));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::F64Load(mem_arg_f64(8)));
    ctx.emit(Instruction::LocalSet(val0));

    // rest-map = __rt_map_dissoc_typed(src, key0, k_desc)
    let kv_header = emit_load_container_kind_i32(ctx, src);
    let k_desc = emit_extract_key_kind(ctx, kv_header);
    let rest_map = ctx.alloc_local();
    ctx.emit(Instruction::LocalGet(src));
    ctx.emit(Instruction::LocalGet(key0));
    ctx.emit(Instruction::LocalGet(k_desc));
    ctx.call_rt("__rt_map_dissoc_typed");
    ctx.emit(Instruction::F64ConvertI32U);
    ctx.emit(Instruction::LocalSet(rest_map));

    emit_core_enum(ctx, "MapDestruct", "some", &[key0, val0, rest_map])?;
    ctx.emit(Instruction::LocalSet(result));
  }
  ctx.emit(Instruction::End);

  ctx.emit(Instruction::LocalGet(result));
  Ok(())
}

pub(super) fn extract_pairs_list_key_val_exprs(pairs_arg: &Calcit) -> Option<Vec<(Calcit, Calcit)>> {
  let is_core_call = |head: &Calcit, name: &str| match head {
    Calcit::Import(import) => import.ns.as_ref() == crate::wasm::host::calcit::CORE_NS && import.def.as_ref() == name,
    Calcit::Symbol { sym, info, .. } => info.at_ns.as_ref() == crate::wasm::host::calcit::CORE_NS && sym.as_ref() == name,
    _ => false,
  };
  let is_list_head = |head: &Calcit| matches!(head, Calcit::Proc(CalcitProc::List)) || is_core_call(head, "[]");
  let Calcit::List(xs) = pairs_arg else {
    return None;
  };
  if xs.len() == 3
    && is_core_call(&xs[0], "chunks")
    && matches!(xs.get(2), Some(Calcit::Number(n)) if *n == 2.0)
    && let Calcit::List(list_xs) = &xs[1]
    && list_xs.first().is_some_and(is_list_head)
    && (list_xs.len() - 1).is_multiple_of(2)
  {
    return Some(
      list_xs
        .iter()
        .skip(1)
        .step_by(2)
        .cloned()
        .zip(list_xs.iter().skip(2).step_by(2).cloned())
        .collect(),
    );
  }
  if xs.first().is_some_and(is_list_head) {
    let mut pairs = Vec::with_capacity(xs.len().saturating_sub(1));
    for item in xs.iter().skip(1) {
      let Calcit::List(pair_xs) = item else {
        return None;
      };
      if pair_xs.len() != 3 || !pair_xs.first().is_some_and(is_list_head) {
        return None;
      }
      pairs.push((pair_xs[1].clone(), pair_xs[2].clone()));
    }
    return Some(pairs);
  }
  None
}

/// `calcit.core/pairs-map xs` — build a map from a list of `[key value]` pairs.
pub(super) fn emit_pairs_map(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "pairs-map")?;
  if let Some(kv_pairs) = extract_pairs_list_key_val_exprs(&args[0]) {
    let key_types = kv_pairs
      .iter()
      .map(|(expr, _)| normalize_map_key_type(&infer_wasm_evidence(ctx, expr).annotation))
      .collect::<Vec<_>>();
    for (idx, left) in key_types.iter().enumerate() {
      if sets::set_comparison_can_erase_kind(left, left, 0) {
        return Err(format!(
          "E_WASM_SET_ELEMENT_KIND: pairs-map requires statically non-colliding key types in the current scalar ABI, found `{}`",
          left.to_brief_string()
        ));
      }
      for right in key_types.iter().skip(idx + 1) {
        if sets::set_comparison_can_erase_kind(left, right, 0) && !sets::are_disjoint_number_and_heap_types(left, right) {
          return Err(format!(
            "E_WASM_SET_ELEMENT_KIND: pairs-map cannot mix `{}` and `{}` keys in the current scalar ABI",
            left.to_brief_string(),
            right.to_brief_string()
          ));
        }
      }
    }
    let mut flat_args = Vec::with_capacity(kv_pairs.len() * 2);
    for (k, v) in kv_pairs {
      flat_args.push(k);
      flat_args.push(v);
    }
    return emit_map_new(ctx, &flat_args);
  } else {
    let xs_ty = infer_wasm_static_type(ctx, &args[0]).map(|ty| CalcitTypeAnnotation::expand_schema_alias(&ty));
    let elem_ty = match xs_ty.as_deref() {
      Some(CalcitTypeAnnotation::List(elem_ty)) => Some(CalcitTypeAnnotation::expand_schema_alias(elem_ty)),
      Some(CalcitTypeAnnotation::Tuple(slots)) => {
        let elem = CalcitTypeAnnotation::homogeneous_tuple_item(slots).or_else(|| slots.first());
        elem.map(CalcitTypeAnnotation::expand_schema_alias)
      }
      _ => None,
    };
    let key_ty = match elem_ty.as_deref() {
      Some(CalcitTypeAnnotation::Tuple(items)) if !items.is_empty() => normalize_map_key_type(&items[0]),
      Some(CalcitTypeAnnotation::List(inner)) => normalize_map_key_type(inner),
      Some(other) => {
        return Err(format!(
          "E_WASM_SET_ELEMENT_KIND: pairs-map requires a statically proven pair key type in the current scalar ABI, found `{}`",
          other.to_brief_string()
        ));
      }
      None => {
        return Err(format!(
          "E_WASM_SET_ELEMENT_KIND: pairs-map requires a List of pairs with statically proven key types, found `{}`",
          xs_ty
            .as_deref()
            .map(|t| t.to_brief_string())
            .unwrap_or_else(|| "Dynamic".to_owned())
        ));
      }
    };
    if sets::set_comparison_can_erase_kind(&key_ty, &key_ty, 0) {
      return Err(format!(
        "E_WASM_SET_ELEMENT_KIND: pairs-map requires a statically non-colliding key type in the current scalar ABI, found `{}`",
        key_ty.to_brief_string()
      ));
    }
  }

  let (pair_k_kind, pair_v_kind) = match infer_wasm_static_type(ctx, &args[0])
    .map(|ty| CalcitTypeAnnotation::expand_schema_alias(&ty))
    .as_deref()
  {
    Some(CalcitTypeAnnotation::List(elem)) | Some(CalcitTypeAnnotation::Set(elem)) => {
      let elem_exp = CalcitTypeAnnotation::expand_schema_alias(elem);
      match elem_exp.as_ref() {
        CalcitTypeAnnotation::Tuple(slots) if slots.len() == 2 => (
          ContainerSlotKind::from_type_annotation(&slots[0]),
          ContainerSlotKind::from_type_annotation(&slots[1]),
        ),
        CalcitTypeAnnotation::List(inner) => (
          ContainerSlotKind::from_type_annotation(inner),
          ContainerSlotKind::from_type_annotation(inner),
        ),
        _ => (ContainerSlotKind::DynamicBoxed, ContainerSlotKind::DynamicBoxed),
      }
    }
    _ => (ContainerSlotKind::DynamicBoxed, ContainerSlotKind::DynamicBoxed),
  };
  let pair_kv_kind = ContainerSlotKind::pack_kv(pair_k_kind, pair_v_kind);

  let xs_ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let xs_count = emit_load_container_count_i32(ctx, xs_ptr);
  let empty_map_f64 = ctx.alloc_local();
  emit_map_new(ctx, &[])?;
  ctx.emit(Instruction::LocalSet(empty_map_f64));
  let acc = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(empty_map_f64));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(acc));

  let i = ctx.alloc_i32(0);
  let pair_ptr = ctx.alloc_local_typed(ValType::I32);
  let k = ctx.alloc_local();
  let v = ctx.alloc_local();
  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i, xs_count);
  ctx.emit(Instruction::LocalGet(xs_ptr));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(pair_ptr));

  let pair_count = emit_load_container_count_i32(ctx, pair_ptr);
  ctx.emit(Instruction::LocalGet(pair_count));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Ne);
  ctx.begin_block_if();
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);

  ctx.emit(Instruction::LocalGet(pair_ptr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(8)));
  ctx.emit(Instruction::LocalSet(k));
  ctx.emit(Instruction::LocalGet(pair_ptr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(16)));
  ctx.emit(Instruction::LocalSet(v));

  ctx.emit(Instruction::LocalGet(acc));
  ctx.emit(Instruction::LocalGet(k));
  ctx.emit(Instruction::LocalGet(v));
  ctx.emit(Instruction::I32Const(pair_kv_kind as i32));
  ctx.call_rt("__rt_map_assoc");
  ctx.emit(Instruction::LocalSet(acc));

  ctx.i32_inc(i);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  ctx.ptr_to_f64(acc);
  Ok(())
}

/// Core body for `zipmap xs ys` — local 0 = xs (f64), local 1 = ys (f64).
pub(super) fn emit_zipmap_from_locals(ctx: &mut WasmGenCtx, xs_f64: u32, ys_f64: u32) -> Result<(), String> {
  let xs_ptr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(xs_f64));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(xs_ptr));

  let ys_ptr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(ys_f64));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(ys_ptr));

  let xs_count = emit_load_container_count_i32(ctx, xs_ptr);
  let ys_count = emit_load_container_count_i32(ctx, ys_ptr);
  let xs_kind = emit_load_container_kind_i32(ctx, xs_ptr);
  let ys_kind = emit_load_container_kind_i32(ctx, ys_ptr);
  let add_kv_kind = emit_pack_kv_kinds(ctx, xs_kind, ys_kind);

  // min_count = min(xs_count, ys_count)
  let min_count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(xs_count));
  ctx.emit(Instruction::LocalGet(ys_count));
  ctx.emit(Instruction::LocalGet(xs_count));
  ctx.emit(Instruction::LocalGet(ys_count));
  ctx.emit(Instruction::I32LtU);
  ctx.emit(Instruction::Select);
  ctx.emit(Instruction::LocalSet(min_count));

  // result = empty map
  let result = ctx.alloc_local();
  emit_map_new(ctx, &[])?;
  ctx.emit(Instruction::LocalSet(result));

  let i = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i, min_count);

  // k = xs[i]
  let k = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(xs_ptr));
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(k));

  // v = ys[i]
  let v = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(ys_ptr));
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(v));

  // result = map_assoc(result, k, v)
  let result_i32 = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(result));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(result_i32));
  ctx.emit(Instruction::LocalGet(result_i32));
  ctx.emit(Instruction::LocalGet(k));
  ctx.emit(Instruction::LocalGet(v));
  ctx.emit(Instruction::LocalGet(add_kv_kind));
  ctx.call_rt("__rt_map_assoc");
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::LocalSet(result));

  ctx.i32_inc(i);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  ctx.emit(Instruction::LocalGet(result));
  Ok(())
}

/// `zipmap xs ys` — call-site intercept.
pub(super) fn emit_zipmap(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() != 2 {
    return Err(format!("zipmap expects 2 args, got {}", args.len()));
  }
  let xs_ty = infer_wasm_static_type(ctx, &args[0]).map(|ty| CalcitTypeAnnotation::expand_schema_alias(&ty));
  match xs_ty.as_deref() {
    Some(CalcitTypeAnnotation::List(elem_ty)) => {
      let key_ty = normalize_map_key_type(elem_ty);
      let is_empty_list = matches!(
        &args[0],
        Calcit::List(xs) if xs.len() == 1 && matches!(xs.first(), Some(Calcit::Proc(CalcitProc::List)))
      );
      if !(is_empty_list
        && matches!(
          key_ty.as_ref(),
          CalcitTypeAnnotation::TypeVar(_) | CalcitTypeAnnotation::TypeSlot(_)
        ))
        && sets::set_comparison_can_erase_kind(&key_ty, &key_ty, 0)
      {
        return Err(format!(
          "E_WASM_SET_ELEMENT_KIND: zipmap requires statically non-colliding key types in the current scalar ABI, found `{}`",
          key_ty.to_brief_string()
        ));
      }
    }
    other => {
      return Err(format!(
        "E_WASM_SET_ELEMENT_KIND: zipmap requires a List of keys with statically proven key types, found `{}`",
        other.map(|t| t.to_brief_string()).unwrap_or_else(|| "Dynamic".to_owned())
      ));
    }
  }
  let xs = ctx.alloc_local();
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(xs));
  let ys = ctx.alloc_local();
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(ys));
  emit_zipmap_from_locals(ctx, xs, ys)
}
