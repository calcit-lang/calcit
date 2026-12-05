use super::*;

// ===========================================================================
// List operations — layout: [count:u32 @ 0][elem_kind:u32 @ 4] [elem0:f64 @ 8] ...
// ===========================================================================

/// `[] elem0 elem1 ...` — create a list with static arity.
pub(super) fn emit_list_new(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  let count = args.len();
  let elem_descs: Vec<u32> = args.iter().map(|arg| ContainerSlotKind::infer_expr_slot_desc(ctx, arg)).collect();
  let joined = elem_descs
    .iter()
    .copied()
    .fold(ContainerSlotKind::EmptyUntyped as u32, heap::join_slot_desc_const);
  let has_strict_boxed_elem = elem_descs.iter().any(|&d| (d & heap::ELEM_STRICT_BOXED_FLAG) != 0);
  // Fixed heterogeneous tuples (`[1 "a"]`) store raw scalars at their statically known positions;
  // only set STRICT_BOXED when no unboxed PureScalar element enters the list, OR when an element
  // already carries STRICT_BOXED open storage (requiring all elements to be boxed uniformly).
  let has_unboxed_scalar = elem_descs
    .iter()
    .any(|&d| (d & heap::SLOT_KIND_MASK) == ContainerSlotKind::PureScalar as u32);
  let elem_desc = if has_strict_boxed_elem {
    super::strict_boxed_slot_desc()
  } else if (joined & heap::ELEM_STRICT_BOXED_FLAG) != 0 && has_unboxed_scalar {
    ContainerSlotKind::DynamicBoxed as u32
  } else {
    joined
  };
  let total_bytes = ((1 + count) * 8) as i32;
  let ptr = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, total_bytes, ptr, "list");

  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(count as i32));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(elem_desc as i32));
  ctx.emit(Instruction::I32Store(mem_arg_i32(4)));

  for (i, arg) in args.iter().enumerate() {
    ctx.emit(Instruction::LocalGet(ptr));
    if has_strict_boxed_elem {
      emit_storage_value(ctx, arg, NativeValRepr::F64, &OpenStorage::Boxed)?;
    } else {
      emit_expr(ctx, arg)?;
    }
    ctx.emit(Instruction::F64Store(mem_arg_f64(((1 + i) * 8) as u64)));
  }

  ctx.ptr_to_f64(ptr);
  Ok(())
}

/// Builds a list from already-evaluated f64 locals with explicit `ContainerSlotKind`.
pub(super) fn emit_list_from_locals_desc(ctx: &mut WasmGenCtx, items: &[u32], elem_desc: u32) -> u32 {
  let actual_desc = if items.is_empty() {
    ContainerSlotKind::EmptyUntyped as u32
  } else {
    elem_desc
  };
  let ptr = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, ((1 + items.len()) * 8) as i32, ptr, "list");
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(items.len() as i32));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(actual_desc as i32));
  ctx.emit(Instruction::I32Store(mem_arg_i32(4)));
  for (i, item) in items.iter().enumerate() {
    ctx.emit(Instruction::LocalGet(ptr));
    ctx.emit(Instruction::LocalGet(*item));
    ctx.emit(Instruction::F64Store(mem_arg_f64(((1 + i) * 8) as u64)));
  }
  let list = ctx.alloc_local();
  ctx.ptr_to_f64(ptr);
  ctx.emit(Instruction::LocalSet(list));
  list
}

pub(super) fn emit_list_from_locals_typed(ctx: &mut WasmGenCtx, items: &[u32], elem_kind: ContainerSlotKind) -> u32 {
  emit_list_from_locals_desc(ctx, items, elem_kind as u32)
}

/// Builds a list from already-evaluated f64 locals and returns the f64 local
/// holding the list pointer.
pub(super) fn emit_list_from_locals(ctx: &mut WasmGenCtx, items: &[u32]) -> u32 {
  emit_list_from_locals_typed(ctx, items, ContainerSlotKind::DynamicBoxed)
}

/// Materialize a scalar only when a selected value leaves its typed context.
pub(super) fn box_open_scalar(ctx: &mut WasmGenCtx, raw: u32, kind: &str) {
  let ptr = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, 8, ptr, kind);
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::LocalGet(raw));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  ctx.ptr_to_f64(ptr);
}

pub(super) const LIST_BOUNDS_TRAP: &str = "&list:nth: index out of bounds";

/// `&list:nth list idx` — element at dynamic index.
pub(super) fn emit_list_nth(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  emit_list_nth_selected(ctx, args, None)
}

pub(super) fn emit_list_nth_selected(
  ctx: &mut WasmGenCtx,
  args: &[Calcit],
  selection: Option<(&ImplSelector, &[Arc<CalcitTypeAnnotation>])>,
) -> Result<(), String> {
  expect_arity(2, args, "&list:nth expects 2 args")?;
  let receiver_boxed = {
    let ev = infer_wasm_evidence(ctx, &args[0]);
    ev.storage == OpenStorage::Boxed
      || matches!(&ev.storage, OpenStorage::ListOf(inner) if matches!(inner.as_ref(), OpenStorage::Boxed))
  };
  let positional = if selection.is_none() && !matches!(args[1], Calcit::Number(_)) {
    infer_wasm_static_type(ctx, &args[0]).and_then(|ty| extract_fixed_list_slot_types(ctx, &args[0], &ty))
  } else {
    None
  };
  let ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let index_value = ctx.alloc_local();
  equality::emit_number_expr_unboxed(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(index_value));

  // &list:nth is an internal unchecked-payload primitive: a successful call
  // returns T, while an invalid index traps instead of leaking nil as T.
  let index = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(index_value));
  ctx.emit(Instruction::I32TruncSatF64U);
  ctx.emit(Instruction::LocalSet(index));
  let count = emit_load_container_count_i32(ctx, ptr);

  ctx.emit(Instruction::LocalGet(index));
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32LtU);
  ctx.emit(Instruction::LocalGet(index));
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::LocalGet(index_value));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));

  if let Some((selector, slots)) = selection {
    for (position, slot) in slots.iter().enumerate() {
      let selected = selector
        .index_of(&WasmTypeEvidence::contract(slot.clone()))
        .ok_or("missing tuple member")?;
      ctx.emit(Instruction::LocalGet(index));
      ctx.emit(Instruction::I32Const(position as i32));
      ctx.emit(Instruction::I32Eq);
      ctx.begin_block_if();
      ctx.emit(Instruction::I32Const(selected as i32));
      ctx.emit(Instruction::LocalSet(selector.local));
      ctx.end_one();
    }
  }

  // offset = (1 + idx) * 8
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::LocalGet(index));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  if let Some(fields) = positional.filter(|fields| fields.windows(2).any(|pair| pair[0] != pair[1])) {
    let raw = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(raw));
    for (pos, field) in fields.iter().enumerate() {
      let Some(kind) = proven_scalar_kind(&expand_wasm_value_type(field)) else {
        continue;
      };
      ctx.emit(Instruction::LocalGet(index));
      ctx.emit(Instruction::I32Const(pos as i32));
      ctx.emit(Instruction::I32Eq);
      ctx.begin_block_if();
      box_open_scalar(ctx, raw, kind);
      ctx.emit(Instruction::LocalSet(raw));
      ctx.emit(Instruction::End);
    }
    ctx.emit(Instruction::LocalGet(raw));
  } else if receiver_boxed {
    let raw = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(raw));
    heap::emit_box_list_elem_from_ptr(ctx, ptr, raw);
    ctx.emit(Instruction::LocalGet(raw));
  }
  ctx.emit(Instruction::Else);
  if ctx.runtime_fn_index.contains_key(TRAP_WRITER) {
    emit_trap_text(ctx, "&list:nth: index out of bounds\n")?;
  }
  ctx.call_rt(LIST_BOUNDS_TRAP);
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  Ok(())
}

/// `&list:first list` — `Option :some first`, or `Option :none` for an empty list.
pub(super) fn emit_list_first(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&list:first expects 1 arg")?;
  let receiver_boxed = {
    let ev = infer_wasm_evidence(ctx, &args[0]);
    ev.storage == OpenStorage::Boxed
      || matches!(&ev.storage, OpenStorage::ListOf(inner) if matches!(inner.as_ref(), OpenStorage::Boxed))
  };
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let count = emit_load_container_count_i32(ctx, src);
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_option_enum(ctx, None)?;
  ctx.emit(Instruction::Else);
  let value = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::F64Load(mem_arg_f64(8)));
  ctx.emit(Instruction::LocalSet(value));
  if receiver_boxed {
    heap::emit_box_list_elem_from_ptr(ctx, src, value);
  }
  emit_option_enum(ctx, Some(value))?;
  ctx.emit(Instruction::End);
  Ok(())
}

/// `&list:last list` — `Option :some last`, or `Option :none` for an empty list.
pub(super) fn emit_list_last(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&list:last expects 1 arg")?;
  let receiver_boxed = {
    let ev = infer_wasm_evidence(ctx, &args[0]);
    ev.storage == OpenStorage::Boxed
      || matches!(&ev.storage, OpenStorage::ListOf(inner) if matches!(inner.as_ref(), OpenStorage::Boxed))
  };
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let count = emit_load_container_count_i32(ctx, src);
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_option_enum(ctx, None)?;
  ctx.emit(Instruction::Else);
  // last element is at src + 8 + (count-1)*8
  let last_idx = ctx.i32_offset(count, -1);
  let value = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(last_idx));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(value));
  if receiver_boxed {
    heap::emit_box_list_elem_from_ptr(ctx, src, value);
  }
  emit_option_enum(ctx, Some(value))?;
  ctx.emit(Instruction::End);
  Ok(())
}

/// `&list:rest list` — new list without the first element.
pub(super) fn emit_list_rest(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&list:rest expects 1 arg")?;
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let old_count = emit_load_container_count_i32(ctx, src);
  let elem_kind = emit_load_container_kind_i32(ctx, src);

  // Clamp at zero so `rest []` remains an empty list instead of underflowing.
  let new_count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(old_count));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::LocalGet(old_count));
  ctx.emit(Instruction::Select);
  ctx.emit(Instruction::LocalSet(new_count));

  // total_slots = 1 + new_count
  let dst = emit_alloc_typed_list_dyn(ctx, new_count, elem_kind);

  // Copy elements: dst[8..] ← src[16..]
  let dst_base = emit_addr_offset(ctx, dst, 8);
  let src_base = emit_addr_offset(ctx, src, 16);
  emit_copy_f64_loop(ctx, dst_base, src_base, new_count);

  ctx.ptr_to_f64(dst);
  Ok(())
}

fn emit_list_add_one(ctx: &mut WasmGenCtx, args: &[Calcit], at_front: bool, op_name: &str) -> Result<(), String> {
  expect_arity(2, args, &format!("{op_name} expects 2 args"))?;
  let base_ev = infer_wasm_evidence(ctx, &args[0]);
  let base_boxed = matches!(&base_ev.storage, OpenStorage::Boxed)
    || matches!(&base_ev.storage, OpenStorage::ListOf(inner) if matches!(inner.as_ref(), OpenStorage::Boxed));
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let old_count = emit_load_container_count_i32(ctx, src);
  let src_desc = emit_load_container_kind_i32(ctx, src);
  let add_desc = if base_boxed {
    heap::pack_slot_desc(ContainerSlotKind::DynamicBoxed, true, heap::ScalarKindTag::Unknown)
  } else {
    ContainerSlotKind::infer_expr_slot_desc(ctx, &args[1])
  };
  let out_desc = emit_join_slot_kind_with_const_i32(ctx, src_desc, add_desc);
  let add_desc_local = ctx.alloc_i32(add_desc as i32);
  // Evaluate element into a local BEFORE allocation.
  let elem = ctx.alloc_local();
  if base_boxed {
    emit_storage_value(ctx, &args[1], NativeValRepr::F64, &OpenStorage::Boxed)?;
  } else {
    emit_expr(ctx, &args[1])?;
  }
  ctx.emit(Instruction::LocalSet(elem));
  if !base_boxed {
    heap::emit_maybe_box_elem_for_target_desc(ctx, elem, add_desc_local, out_desc);
  }

  let new_count = ctx.i32_offset(old_count, 1);
  let dst = emit_alloc_typed_list_dyn(ctx, new_count, out_desc);

  if at_front {
    ctx.emit(Instruction::LocalGet(dst));
    ctx.emit(Instruction::LocalGet(elem));
    ctx.emit(Instruction::F64Store(mem_arg_f64(8)));
    let dst_base = emit_addr_offset(ctx, dst, 16);
    let src_base = emit_addr_offset(ctx, src, 8);
    heap::emit_copy_f64_or_box_elems(ctx, dst_base, src_base, old_count, src_desc, out_desc);
  } else {
    let dst_base = emit_addr_offset(ctx, dst, 8);
    let src_base = emit_addr_offset(ctx, src, 8);
    heap::emit_copy_f64_or_box_elems(ctx, dst_base, src_base, old_count, src_desc, out_desc);
    emit_list_store_elem(ctx, dst, old_count, elem);
  }

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// `append list elem` — new list with element added at end.
pub(super) fn emit_list_append(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  emit_list_add_one(ctx, args, false, "append")
}

/// `prepend list elem` — new list with element at front.
pub(super) fn emit_list_prepend(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  emit_list_add_one(ctx, args, true, "prepend")
}

/// `butlast list` — new list without the last element.
pub(super) fn emit_list_butlast(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "butlast expects 1 arg")?;
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let old_count = emit_load_container_count_i32(ctx, src);
  let elem_kind = emit_load_container_kind_i32(ctx, src);

  // Clamp at zero so `butlast []` remains an empty list instead of underflowing.
  let new_count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(old_count));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::LocalGet(old_count));
  ctx.emit(Instruction::Select);
  ctx.emit(Instruction::LocalSet(new_count));

  let dst = emit_alloc_typed_list_dyn(ctx, new_count, elem_kind);

  let dst_base = emit_addr_offset(ctx, dst, 8);
  let src_base = emit_addr_offset(ctx, src, 8);
  emit_copy_f64_loop(ctx, dst_base, src_base, new_count);

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// `&list:slice list start` or `&list:slice list start end`.
pub(super) fn emit_list_slice(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() < 2 || args.len() > 3 {
    return Err("&list:slice expects 2-3 args".into());
  }
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let count = emit_load_container_count_i32(ctx, src);
  let elem_kind = emit_load_container_kind_i32(ctx, src);

  // Bounds are integers with 0 <= start <= end <= count, as in native; anything else traps.
  let start = ctx.alloc_local_typed(ValType::I32);
  emit_slice_bound(ctx, &args[1], start)?;

  let end = ctx.alloc_local_typed(ValType::I32);
  if args.len() == 3 {
    emit_slice_bound(ctx, &args[2], end)?;
  } else {
    ctx.emit(Instruction::LocalGet(count));
    ctx.emit(Instruction::LocalSet(end));
  }
  ctx.emit(Instruction::LocalGet(start));
  ctx.emit(Instruction::LocalGet(end));
  ctx.emit(Instruction::I32GtU);
  ctx.emit(Instruction::LocalGet(end));
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32GtU);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);

  let new_count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(end));
  ctx.emit(Instruction::LocalGet(start));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::LocalSet(new_count));

  let dst = emit_alloc_typed_list_dyn(ctx, new_count, elem_kind);

  // src_base = src + 8 + start*8
  let src_base = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(start));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(src_base));

  let dst_base = emit_addr_offset(ctx, dst, 8);
  emit_copy_f64_loop(ctx, dst_base, src_base, new_count);

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// Evaluate a slice bound into `target`: a fractional or NaN bound traps here, and
/// `i32.trunc_f64_u` traps on negative, infinite or too-large bounds.
fn emit_slice_bound(ctx: &mut WasmGenCtx, arg: &Calcit, target: u32) -> Result<(), String> {
  let value = ctx.alloc_local();
  emit_expr(ctx, arg)?;
  ctx.emit(Instruction::LocalSet(value));
  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalGet(value));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(target));
  Ok(())
}

/// `&list:reverse list` — new list in reverse order.
pub(super) fn emit_list_reverse(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&list:reverse expects 1 arg")?;
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let count = emit_load_container_count_i32(ctx, src);
  let elem_kind = emit_load_container_kind_i32(ctx, src);

  let dst = emit_alloc_typed_list_dyn(ctx, count, elem_kind);

  // Loop: dst[8 + i*8] = src[8 + (count-1-i)*8]
  let i = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();

  ctx.loop_exit_if_ge(i, count);

  // dst addr = dst + 8 + i*8
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);

  // src addr = src + 8 + (count-1-i)*8
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::I32Const(8));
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

/// `&list:sort list comparator` — return a stable sorted copy.
///
/// WASM does not yet implement Calcit's heterogeneous one-argument total
/// ordering. Requiring an explicit comparator keeps the supported path
/// type-directed and avoids silently returning an unsorted list.
pub(super) fn emit_list_sort(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  #[derive(Clone, Copy, PartialEq, Eq)]
  enum DefaultSortElemKind {
    Number,
    String,
    Tag,
    Bool,
    Nil,
    Unit,
  }

  fn classify_default_sort_elem(elem: &CalcitTypeAnnotation) -> Option<DefaultSortElemKind> {
    match elem {
      CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => Some(DefaultSortElemKind::Number),
      CalcitTypeAnnotation::String => Some(DefaultSortElemKind::String),
      CalcitTypeAnnotation::Tag => Some(DefaultSortElemKind::Tag),
      CalcitTypeAnnotation::Bool => Some(DefaultSortElemKind::Bool),
      CalcitTypeAnnotation::Nil => Some(DefaultSortElemKind::Nil),
      CalcitTypeAnnotation::Unit => Some(DefaultSortElemKind::Unit),
      _ => None,
    }
  }

  fn default_sort_elem_annotation(kind: DefaultSortElemKind) -> Arc<CalcitTypeAnnotation> {
    Arc::new(match kind {
      DefaultSortElemKind::Number => CalcitTypeAnnotation::Number,
      DefaultSortElemKind::String => CalcitTypeAnnotation::String,
      DefaultSortElemKind::Tag => CalcitTypeAnnotation::Tag,
      DefaultSortElemKind::Bool => CalcitTypeAnnotation::Bool,
      DefaultSortElemKind::Nil => CalcitTypeAnnotation::Nil,
      DefaultSortElemKind::Unit => CalcitTypeAnnotation::Unit,
    })
  }

  if !(1..=2).contains(&args.len()) {
    return Err("&list:sort in WASM requires a list and an optional 2-argument comparator".into());
  }
  let default_compare_elem_type = if args.len() == 1 {
    let list_type = infer_wasm_static_type(ctx, &args[0]).map(|ty| CalcitTypeAnnotation::expand_schema_alias(&ty));
    let resolved_kind = match list_type.as_deref() {
      Some(CalcitTypeAnnotation::List(elem)) => {
        let elem = CalcitTypeAnnotation::expand_schema_alias(elem);
        if matches!(elem.as_ref(), CalcitTypeAnnotation::Never) {
          Some(DefaultSortElemKind::Number)
        } else {
          classify_default_sort_elem(elem.as_ref())
        }
      }
      Some(CalcitTypeAnnotation::Tuple(elems)) => {
        let mut tuple_kind: Option<DefaultSortElemKind> = None;
        let ok = elems.iter().all(|elem| {
          let elem = CalcitTypeAnnotation::expand_schema_alias(elem);
          if matches!(elem.as_ref(), CalcitTypeAnnotation::Never) {
            return true;
          }
          let Some(kind) = classify_default_sort_elem(elem.as_ref()) else {
            return false;
          };
          match tuple_kind {
            None => {
              tuple_kind = Some(kind);
              true
            }
            Some(prev) => prev == kind,
          }
        });
        if ok {
          Some(tuple_kind.unwrap_or(DefaultSortElemKind::Number))
        } else {
          None
        }
      }
      _ => None,
    };
    let Some(kind) = resolved_kind else {
      return Err("&list:sort in WASM requires a list and an explicit 2-argument comparator".into());
    };
    Some(default_sort_elem_annotation(kind))
  } else {
    None
  };

  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let count = emit_load_container_count_i32(ctx, src);
  let elem_kind = emit_load_container_kind_i32(ctx, src);
  let dst = emit_alloc_typed_list_dyn(ctx, count, elem_kind);

  let dst_base = emit_addr_offset(ctx, dst, 8);
  let src_base = emit_addr_offset(ctx, src, 8);
  emit_copy_f64_loop(ctx, dst_base, src_base, count);

  // Stable insertion sort is a compact baseline for immutable Calcit lists.
  // Equal (and NaN) comparator results do not move the left element.
  let left = ctx.alloc_local();
  let key = ctx.alloc_local();
  let comparator = if default_compare_elem_type.is_some() {
    FoldlCallKind::Proc(CalcitProc::NativeCompare)
  } else {
    resolve_callee_kind(ctx, &args[1], left, key).map_err(|error| format!("&list:sort comparator is not callable in WASM: {error}"))?
  };
  let i = ctx.alloc_i32(1);
  let j = ctx.alloc_local_typed(ValType::I32);
  let previous_index = ctx.alloc_local_typed(ValType::I32);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i, count);

  emit_list_load_elem(ctx, dst, i);
  ctx.emit(Instruction::LocalSet(key));
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::LocalSet(j));

  ctx.begin_block();
  ctx.begin_loop();

  // j == 0 means the key belongs at the beginning.
  ctx.emit(Instruction::LocalGet(j));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::BrIf(1));

  ctx.emit(Instruction::LocalGet(j));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::LocalSet(previous_index));
  emit_list_load_elem(ctx, dst, previous_index);
  ctx.emit(Instruction::LocalSet(left));

  // Shift only when comparator(left, key) > 0. Equal and NaN results retain
  // the original order, matching the interpreter's stable-sort behavior.
  if let Some(elem_ty) = &default_compare_elem_type {
    super::hof::emit_foldl_proc_call(
      ctx,
      &CalcitProc::NativeCompare,
      left,
      key,
      [Some(elem_ty.clone()), Some(elem_ty.clone())],
    )?;
  } else {
    let elem_ev = super::hof::infer_collection_element_evidence(ctx, &args[0]);
    emit_foldl_step(ctx, &comparator, left, key, [elem_ev.clone(), elem_ev])?;
  }
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::BrIf(1));

  emit_list_store_elem(ctx, dst, j, left);
  ctx.emit(Instruction::LocalGet(previous_index));
  ctx.emit(Instruction::LocalSet(j));
  ctx.br_loop();

  ctx.end_block_loop();
  emit_list_store_elem(ctx, dst, j, key);

  ctx.i32_inc(i);
  ctx.br_loop();
  ctx.end_block_loop();

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// Flatten one level starting from a pre-evaluated f64 list local.
/// Used by emit_mapcat and &list:flatten intercepts.
pub(super) fn emit_list_flatten_f64_local(ctx: &mut WasmGenCtx, outer_f64: u32) -> Result<(), String> {
  let outer_ptr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(outer_f64));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(outer_ptr));
  let outer_count = emit_load_container_count_i32(ctx, outer_ptr);

  // === Pass 1: compute total element count & joined elem_kind ===
  let total = ctx.alloc_i32(0);
  let out_kind = ctx.alloc_i32(ContainerSlotKind::EmptyUntyped as i32);
  let i1 = ctx.alloc_i32(0);
  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i1, outer_count);
  let inner_ptr1 = emit_list_load_ptr(ctx, outer_ptr, i1);
  let inner_count1 = emit_load_container_count_i32(ctx, inner_ptr1);
  let inner_kind1 = emit_load_container_kind_i32(ctx, inner_ptr1);
  let joined_kind = emit_join_slot_kind_i32(ctx, out_kind, inner_kind1);
  ctx.emit(Instruction::LocalGet(joined_kind));
  ctx.emit(Instruction::LocalSet(out_kind));
  ctx.emit(Instruction::LocalGet(total));
  ctx.emit(Instruction::LocalGet(inner_count1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(total));
  ctx.i32_inc(i1);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // === Allocate result of size `total` ===
  let dst = emit_alloc_typed_list_dyn(ctx, total, out_kind);

  // === Pass 2: copy elements into result, boxing scalars when widened ===
  let write_idx = ctx.alloc_i32(0);
  let i2 = ctx.alloc_i32(0);
  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i2, outer_count);
  let inner_ptr2 = emit_list_load_ptr(ctx, outer_ptr, i2);
  let inner_count2 = emit_load_container_count_i32(ctx, inner_ptr2);
  let inner_kind2 = emit_load_container_kind_i32(ctx, inner_ptr2);
  let dst_base = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(write_idx));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(dst_base));
  let src_base2 = emit_addr_offset(ctx, inner_ptr2, 8);
  heap::emit_copy_f64_or_box_elems(ctx, dst_base, src_base2, inner_count2, inner_kind2, out_kind);
  ctx.emit(Instruction::LocalGet(write_idx));
  ctx.emit(Instruction::LocalGet(inner_count2));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(write_idx));
  ctx.i32_inc(i2);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// `&list:concat a b ...` / `concat a b ...` with statically known arguments.
/// Zero arguments yield an empty list and a single argument yields that list,
/// matching native semantics; spread calls go through `emit_list_concat_spread`.
pub(super) fn emit_list_concat(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  let Some((first, rest)) = args.split_first() else {
    return emit_list_new(ctx, &[]);
  };
  let mut acc = emit_ptr_to_i32(ctx, first)?;
  if rest.is_empty() {
    ctx.ptr_to_f64(acc);
    return Ok(());
  }
  for extra in rest {
    let src_b = emit_ptr_to_i32(ctx, extra)?;
    acc = emit_list_concat_two_i32(ctx, acc, src_b);
  }
  ctx.ptr_to_f64(acc);
  Ok(())
}

/// `&list:concat a ... & xs` — explicit list arguments followed by a runtime list
/// of lists. Explicit arguments are evaluated first; `xs` contributes each of its
/// items as one more argument, so an empty `xs` adds nothing.
pub(super) fn emit_list_concat_spread(ctx: &mut WasmGenCtx, explicit: &[Calcit], spread: &Calcit) -> Result<(), String> {
  let prefix = if explicit.is_empty() {
    None
  } else {
    emit_list_concat(ctx, explicit)?;
    let prefix_f64 = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(prefix_f64));
    Some(prefix_f64)
  };
  let outer_f64 = ctx.alloc_local();
  emit_expr(ctx, spread)?;
  ctx.emit(Instruction::LocalSet(outer_f64));
  emit_list_flatten_f64_local(ctx, outer_f64)?;
  let Some(prefix_f64) = prefix else {
    return Ok(());
  };
  let src_b = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(src_b));
  let src_a = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(prefix_f64));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(src_a));
  let dst = emit_list_concat_two_i32(ctx, src_a, src_b);
  ctx.ptr_to_f64(dst);
  Ok(())
}

/// Concatenate two lists held in i32 pointer locals; returns the i32 local of the new list.
pub(super) fn emit_list_concat_two_i32(ctx: &mut WasmGenCtx, src_a: u32, src_b: u32) -> u32 {
  let count_a = emit_load_container_count_i32(ctx, src_a);
  let count_b = emit_load_container_count_i32(ctx, src_b);
  let kind_a = emit_load_container_kind_i32(ctx, src_a);
  let kind_b = emit_load_container_kind_i32(ctx, src_b);
  let out_kind = emit_join_slot_kind_i32(ctx, kind_a, kind_b);

  let new_count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(count_a));
  ctx.emit(Instruction::LocalGet(count_b));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(new_count));

  let dst = emit_alloc_typed_list_dyn(ctx, new_count, out_kind);

  // Copy a: dst[8..] <- src_a[8..]
  let dst_base_a = emit_addr_offset(ctx, dst, 8);
  let src_base_a = emit_addr_offset(ctx, src_a, 8);
  heap::emit_copy_f64_or_box_elems(ctx, dst_base_a, src_base_a, count_a, kind_a, out_kind);

  // Copy b: dst[8 + count_a*8 ..] <- src_b[8..]
  let dst_base_b = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(count_a));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(dst_base_b));
  let src_base_b = emit_addr_offset(ctx, src_b, 8);
  heap::emit_copy_f64_or_box_elems(ctx, dst_base_b, src_base_b, count_b, kind_b, out_kind);

  dst
}

/// `&list:assoc list idx value` — new list with element replaced at index.
pub(super) fn emit_list_assoc(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(3, args, "&list:assoc expects 3 args")?;
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let count = emit_load_container_count_i32(ctx, src);
  let src_desc = emit_load_container_kind_i32(ctx, src);
  let add_desc = ContainerSlotKind::infer_expr_slot_desc(ctx, &args[2]);
  let out_desc = emit_join_slot_kind_with_const_i32(ctx, src_desc, add_desc);
  let add_desc_local = ctx.alloc_i32(add_desc as i32);
  let idx = ctx.alloc_local_typed(ValType::I32);
  equality::emit_number_expr_unboxed(ctx, &args[1])?;
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(idx));
  let val = ctx.alloc_local();
  emit_expr(ctx, &args[2])?;
  ctx.emit(Instruction::LocalSet(val));
  heap::emit_maybe_box_elem_for_target_desc(ctx, val, add_desc_local, out_desc);

  let dst = emit_alloc_typed_list_dyn(ctx, count, out_desc);

  // Copy all elements
  let dst_base = emit_addr_offset(ctx, dst, 8);
  let src_base = emit_addr_offset(ctx, src, 8);
  heap::emit_copy_f64_or_box_elems(ctx, dst_base, src_base, count, src_desc, out_desc);

  // Overwrite at idx: dst[8 + idx*8]
  emit_list_store_elem(ctx, dst, idx, val);

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// `&list:assoc-before list idx val` — new list with `val` inserted before position `idx`.
pub(super) fn emit_list_assoc_before(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(3, args, "&list:assoc-before expects 3 args")?;
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let count = emit_load_container_count_i32(ctx, src);
  let src_desc = emit_load_container_kind_i32(ctx, src);
  let add_desc = ContainerSlotKind::infer_expr_slot_desc(ctx, &args[2]);
  let out_desc = emit_join_slot_kind_with_const_i32(ctx, src_desc, add_desc);
  let add_desc_local = ctx.alloc_i32(add_desc as i32);
  let idx = ctx.alloc_local_typed(ValType::I32);
  equality::emit_number_expr_unboxed(ctx, &args[1])?;
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(idx));
  let val = ctx.alloc_local();
  emit_expr(ctx, &args[2])?;
  ctx.emit(Instruction::LocalSet(val));
  heap::emit_maybe_box_elem_for_target_desc(ctx, val, add_desc_local, out_desc);

  // new_count = count + 1
  let new_count = ctx.i32_offset(count, 1);
  let dst = emit_alloc_typed_list_dyn(ctx, new_count, out_desc);

  // Copy [0..idx): dst_base = dst+8, src_base = src+8, n = idx
  let before_n = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::LocalSet(before_n));
  let dst_b1 = emit_addr_offset(ctx, dst, 8);
  let src_b1 = emit_addr_offset(ctx, src, 8);
  heap::emit_copy_f64_or_box_elems(ctx, dst_b1, src_b1, before_n, src_desc, out_desc);

  // Store val at dst[8 + idx*8]
  emit_list_store_elem(ctx, dst, idx, val);

  // Copy [idx..count): dst offset = idx+1, src offset = idx, n = count - idx
  let after_n = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::LocalSet(after_n));

  let dst_b2 = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(dst_b2));

  let src_b2 = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(src_b2));

  heap::emit_copy_f64_or_box_elems(ctx, dst_b2, src_b2, after_n, src_desc, out_desc);

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// `&list:assoc-after list idx val` — new list with `val` inserted after position `idx`.
pub(super) fn emit_list_assoc_after(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(3, args, "&list:assoc-after expects 3 args")?;
  // assoc-after(xs, idx, val) = assoc-before(xs, idx+1, val)
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let count = emit_load_container_count_i32(ctx, src);
  let src_desc = emit_load_container_kind_i32(ctx, src);
  let add_desc = ContainerSlotKind::infer_expr_slot_desc(ctx, &args[2]);
  let out_desc = emit_join_slot_kind_with_const_i32(ctx, src_desc, add_desc);
  let add_desc_local = ctx.alloc_i32(add_desc as i32);
  let idx = ctx.alloc_local_typed(ValType::I32);
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add); // insert_at = idx + 1
  ctx.emit(Instruction::LocalSet(idx));
  let val = ctx.alloc_local();
  emit_expr(ctx, &args[2])?;
  ctx.emit(Instruction::LocalSet(val));
  heap::emit_maybe_box_elem_for_target_desc(ctx, val, add_desc_local, out_desc);

  let new_count = ctx.i32_offset(count, 1);
  let dst = emit_alloc_typed_list_dyn(ctx, new_count, out_desc);

  // Copy [0..idx)
  let before_n = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::LocalSet(before_n));
  let dst_b1 = emit_addr_offset(ctx, dst, 8);
  let src_b1 = emit_addr_offset(ctx, src, 8);
  heap::emit_copy_f64_or_box_elems(ctx, dst_b1, src_b1, before_n, src_desc, out_desc);

  // Store val at dst[8 + idx*8]
  emit_list_store_elem(ctx, dst, idx, val);

  // Copy [idx..count)
  let after_n = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::LocalSet(after_n));

  let dst_b2 = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(dst_b2));

  let src_b2 = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(src_b2));

  heap::emit_copy_f64_or_box_elems(ctx, dst_b2, src_b2, after_n, src_desc, out_desc);

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// `&list:to-set list` — convert list to set, deduplicating elements.
/// Uses same O(n²) dedup as emit_list_distinct but allocates a "set"-tagged block.
pub(super) fn emit_list_to_set(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&list:to-set expects 1 arg")?;
  if let Some(items) = list_literal_items(&args[0]) {
    let elem_types = items
      .iter()
      .map(|item| CalcitTypeAnnotation::expand_schema_alias(&infer_wasm_evidence(ctx, item).annotation))
      .collect::<Vec<_>>();
    for (idx, left) in elem_types.iter().enumerate() {
      if sets::set_comparison_can_erase_kind(left, left, 0) {
        return Err(format!(
          "E_WASM_SET_ELEMENT_KIND: &list:to-set requires statically non-colliding element types in the current scalar ABI, found `{}`",
          left.to_brief_string()
        ));
      }
      for right in elem_types.iter().skip(idx + 1) {
        if sets::set_comparison_can_erase_kind(left, right, 0) && !sets::are_disjoint_number_and_heap_types(left, right) {
          return Err(format!(
            "E_WASM_SET_ELEMENT_KIND: &list:to-set cannot mix `{}` and `{}` in the current scalar ABI",
            left.to_brief_string(),
            right.to_brief_string()
          ));
        }
      }
    }
  } else {
    let list_ev = infer_wasm_evidence(ctx, &args[0]);
    let list_boxed = sets::set_evidence_is_open_boxed(&list_ev);
    let list_ty = Some(CalcitTypeAnnotation::expand_schema_alias(&list_ev.annotation));
    match list_ty.as_deref() {
      Some(CalcitTypeAnnotation::List(elem_ty)) => {
        let elem_ty = CalcitTypeAnnotation::expand_schema_alias(elem_ty);
        if !list_boxed && sets::set_comparison_can_erase_kind(&elem_ty, &elem_ty, 0) {
          return Err(format!(
            "E_WASM_SET_ELEMENT_KIND: &list:to-set requires a statically non-colliding element type in the current scalar ABI, found `{}`",
            elem_ty.to_brief_string()
          ));
        }
      }
      Some(CalcitTypeAnnotation::Tuple(items)) => {
        for (idx, left) in items.iter().enumerate() {
          if !list_boxed && sets::set_comparison_can_erase_kind(left, left, 0) {
            return Err(format!(
              "E_WASM_SET_ELEMENT_KIND: &list:to-set requires statically non-colliding element types in the current scalar ABI, found `{}`",
              left.to_brief_string()
            ));
          }
          for right in items.iter().skip(idx + 1) {
            if !list_boxed
              && sets::set_comparison_can_erase_kind(left, right, 0)
              && !sets::are_disjoint_number_and_heap_types(left, right)
            {
              return Err(format!(
                "E_WASM_SET_ELEMENT_KIND: &list:to-set cannot mix `{}` and `{}` in the current scalar ABI",
                left.to_brief_string(),
                right.to_brief_string()
              ));
            }
          }
        }
      }
      other => {
        return Err(format!(
          "E_WASM_SET_ELEMENT_KIND: &list:to-set requires a List with statically proven element types, found `{}`",
          other.map(|t| t.to_brief_string()).unwrap_or_else(|| "Dynamic".to_owned())
        ));
      }
    }
  }
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let n = emit_load_container_count_i32(ctx, src);
  let elem_kind = emit_load_container_kind_i32(ctx, src);

  let total_slots = ctx.i32_offset(n, 1);
  let dst = emit_alloc_typed_container_dyn(ctx, n, total_slots, "set", elem_kind);

  let write_idx = ctx.alloc_i32(0);

  let i = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i, n);

  let elem = ctx.alloc_local();
  emit_list_load_elem(ctx, src, i);
  ctx.emit(Instruction::LocalSet(elem));

  let j = ctx.alloc_i32(0);
  let found = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(j, write_idx);
  emit_list_load_elem(ctx, dst, j);
  ctx.emit(Instruction::LocalGet(elem));
  ctx.call_rt("__rt_value_equal");
  ctx.begin_block_if();
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::LocalSet(found));
  ctx.emit(Instruction::Br(2));
  ctx.emit(Instruction::End);
  ctx.i32_inc(j);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  ctx.emit(Instruction::LocalGet(found));
  ctx.emit(Instruction::I32Eqz);
  ctx.begin_block_if();
  {
    let write_addr = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(dst));
    ctx.emit(Instruction::LocalGet(write_idx));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalSet(write_addr));
    ctx.emit(Instruction::LocalGet(write_addr));
    ctx.emit(Instruction::LocalGet(elem));
    ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
    ctx.i32_inc(write_idx);
  }
  ctx.emit(Instruction::End);

  ctx.i32_inc(i);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  // Update count to actual write_idx
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::LocalGet(write_idx));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// `&list:dissoc list idx` — new list without element at index.
pub(super) fn emit_list_dissoc(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  use calcit_core::calcit::CalcitSyntax;
  // Handle spread form: (&list:dissoc x & rest_list) — rest_list[0] is the index
  let (list_arg, idx_arg): (&Calcit, Option<&Calcit>) =
    if args.len() == 3 && matches!(args[1], Calcit::Syntax(CalcitSyntax::ArgSpread, _)) {
      (&args[0], None) // spread form: extract idx from rest_list at runtime
    } else if args.len() == 2 {
      (&args[0], Some(&args[1]))
    } else {
      return Err("&list:dissoc expects 2 args".into());
    };

  let src = emit_ptr_to_i32(ctx, list_arg)?;
  let count = emit_load_container_count_i32(ctx, src);
  let elem_kind = emit_load_container_kind_i32(ctx, src);
  let idx = ctx.alloc_local_typed(ValType::I32);
  if let Some(idx_expr) = idx_arg {
    equality::emit_number_expr_unboxed(ctx, idx_expr)?;
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::LocalSet(idx));
  } else {
    // Spread form: rest_list[0] is the index (load first element of the rest list)
    let rest_list_f64 = ctx.alloc_local();
    emit_expr(ctx, &args[2])?;
    ctx.emit(Instruction::LocalSet(rest_list_f64));
    let rest_list_i32 = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(rest_list_f64));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::LocalSet(rest_list_i32));
    // Load element 0: offset 8 from list start
    let idx_f64 = ctx.alloc_local();
    ctx.emit(Instruction::LocalGet(rest_list_i32));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
    ctx.emit(Instruction::LocalSet(idx_f64));
    equality::emit_unbox_scalar_if_tag(ctx, idx_f64, "number", false);
    ctx.emit(Instruction::LocalGet(idx_f64));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::LocalSet(idx));
  }

  let new_count = ctx.i32_offset(count, -1);

  let dst = emit_alloc_typed_list_dyn(ctx, new_count, elem_kind);

  // Copy [0..idx): src_base = src+8, dst_base = dst+8, n = idx
  let before_n = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::LocalSet(before_n));
  let dst_b1 = emit_addr_offset(ctx, dst, 8);
  let src_b1 = emit_addr_offset(ctx, src, 8);
  emit_copy_f64_loop(ctx, dst_b1, src_b1, before_n);

  // Copy [idx+1..count): n = count - idx - 1
  let after_n = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::LocalSet(after_n));

  // dst_base2 = dst + 8 + idx*8
  let dst_b2 = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(dst_b2));

  // src_base2 = src + 8 + (idx+1)*8
  let src_b2 = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(src));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(src_b2));

  emit_copy_f64_loop(ctx, dst_b2, src_b2, after_n);

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// `list? x` — true (1.0) when x is a list value.
/// Implemented as: (type-of x) == list-tag
pub(super) fn emit_list_q(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "list?")?;
  let list_tag = get_type_tag(ctx, "list");
  ctx.emit(f64_const(1.0));
  ctx.emit(f64_const(0.0));
  emit_type_of(ctx, args)?;
  ctx.emit(f64_const(list_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::Select);
  Ok(())
}

/// `&list:contains? list idx` — true if 0 ≤ idx < count.
pub(super) fn emit_list_contains(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&list:contains? expects 2 args")?;
  let ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let count = emit_load_container_count_i32(ctx, ptr);
  let index = ctx.alloc_local();
  equality::emit_number_expr_unboxed(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(index));
  emit_list_index_in_bounds_from_locals(ctx, count, index);
  Ok(())
}

/// Check a numeric list index without trapping on fractions, negatives, or non-finite values.
pub(super) fn emit_list_index_in_bounds_from_locals(ctx: &mut WasmGenCtx, count_local: u32, index_local: u32) {
  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Ge);
  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(Instruction::LocalGet(count_local));
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(Instruction::F64Trunc);
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::F64ConvertI32U);
}

/// `&list:includes? list value` — linear scan for matching f64 value.
pub(super) fn emit_list_includes(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&list:includes? expects 2 args")?;
  let ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let count = emit_load_container_count_i32(ctx, ptr);
  let target = ctx.alloc_local();
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(target));

  let result = ctx.alloc_local();
  ctx.emit(f64_const(0.0)); // default: false
  ctx.emit(Instruction::LocalSet(result));

  let i = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();

  ctx.loop_exit_if_ge(i, count);

  // Load elem at ptr + 8 + i*8
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(target));
  ctx.call_rt("__rt_value_equal");

  ctx.begin_block_if();
  ctx.emit(f64_const(1.0));
  ctx.emit(Instruction::LocalSet(result));
  ctx.emit(Instruction::Br(2)); // break outer block
  ctx.emit(Instruction::End); // end if

  ctx.i32_inc(i);
  ctx.br_loop();

  ctx.end_block_loop();

  ctx.emit(Instruction::LocalGet(result));
  Ok(())
}

// ===========================================================================
// BufList operations — layout: [cap:u32 @ 0][elem_kind:u32 @ 4][count:u32 @ 8][reserved:u32 @ 12][elem0:f64 @ 16]...
// Mutable append-only list. `push` and `concat` mutate in-place.
// ===========================================================================

pub(super) const BUF_LIST_INITIAL_CAPACITY: i32 = 8;

/// `(&buf-list:new)` — create empty BufList with initial capacity
pub(super) fn emit_buf_list_new(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if !args.is_empty() {
    return Err("&buf-list:new expects 0 args".into());
  }
  // Allocate: 2 header f64 slots (16 bytes: cap, elem_kind, count, reserved) + initial_capacity data slots
  let total_slots = 2 + BUF_LIST_INITIAL_CAPACITY;
  let byte_size = total_slots * 8;
  let ptr = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, byte_size, ptr, "buf-list");
  // Store capacity:u32 @ 0, elem_kind:u32 @ 4, count:u32 @ 8, reserved:u32 @ 12
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(BUF_LIST_INITIAL_CAPACITY));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(ContainerSlotKind::EmptyUntyped as i32));
  ctx.emit(Instruction::I32Store(mem_arg_i32(4)));
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Store(mem_arg_i32(8)));
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Store(mem_arg_i32(12)));
  // Return as f64
  ctx.ptr_to_f64(ptr);
  Ok(())
}

/// `(&buf-list:push buf item)` — mutates buf, returns buf.
/// If count == capacity, grow to 2x capacity.
pub(super) fn emit_buf_list_push(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&buf-list:push expects 2 args")?;
  let buf_ptr = emit_ptr_to_i32(ctx, &args[0])?;

  // Load count:u32 @ 8, capacity:u32 @ 0, elem_kind:u32 @ 4
  let count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(8)));
  ctx.emit(Instruction::LocalSet(count));

  let capacity = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalSet(capacity));

  let elem_ev = infer_wasm_evidence(ctx, &args[1]);
  let elem_ty = expand_wasm_value_type(elem_ev.scalar_origin.as_ref().unwrap_or(&elem_ev.annotation));
  let box_elem = super::storage_already_boxed_for_boxed_slot(&elem_ev.storage)
    || (matches!(
      elem_ty.as_ref(),
      CalcitTypeAnnotation::Tuple(slots) if super::specialization::tuple_slots_have_colliding_kinds(slots)
    ) && super::expr_and_evidence_boxable_as_boxed(ctx, &args[1], &elem_ev));
  let old_desc = emit_load_container_kind_i32(ctx, buf_ptr);
  let add_desc = if box_elem {
    super::strict_boxed_slot_desc()
  } else {
    ContainerSlotKind::infer_expr_slot_desc(ctx, &args[1])
  };
  let new_desc = emit_join_slot_kind_with_const_i32(ctx, old_desc, add_desc);
  let add_desc_local = ctx.alloc_i32(add_desc as i32);

  // if count >= capacity, grow
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::LocalGet(capacity));
  ctx.emit(Instruction::I32GeU);
  ctx.begin_block_if();
  {
    // New capacity = old * 2
    let new_cap = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(capacity));
    ctx.emit(Instruction::I32Const(2));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::LocalSet(new_cap));

    // Allocate new buffer: (2 + new_cap) * 8
    let new_size = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(new_cap));
    ctx.emit(Instruction::I32Const(2));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::LocalSet(new_size));

    let new_ptr = ctx.alloc_local_typed(ValType::I32);
    emit_bump_alloc_dynamic(ctx, new_size, new_ptr, "buf-list");

    emit_store_container_header(ctx, new_ptr, new_cap, new_desc);
    ctx.emit(Instruction::LocalGet(new_ptr));
    ctx.emit(Instruction::LocalGet(count));
    ctx.emit(Instruction::I32Store(mem_arg_i32(8)));
    ctx.emit(Instruction::LocalGet(new_ptr));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::I32Store(mem_arg_i32(12)));

    // Copy old data: new_ptr+16 ← buf_ptr+16, count elements (boxing PureScalar(tag) on widening)
    let dst_base = emit_addr_offset(ctx, new_ptr, 16);
    let src_base = emit_addr_offset(ctx, buf_ptr, 16);
    heap::emit_copy_f64_or_box_elems(ctx, dst_base, src_base, count, old_desc, new_desc);

    // Update buf_ptr to new_ptr
    ctx.emit(Instruction::LocalGet(new_ptr));
    ctx.emit(Instruction::LocalSet(buf_ptr));
  }
  ctx.emit(Instruction::Else);
  {
    let base = emit_addr_offset(ctx, buf_ptr, 16);
    heap::emit_copy_f64_or_box_elems(ctx, base, base, count, old_desc, new_desc);
  }
  ctx.emit(Instruction::End); // end if

  // Store updated elem_desc in place (whether grown or not).
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::LocalGet(new_desc));
  ctx.emit(Instruction::I32Store(mem_arg_i32(4)));

  // Store the new element at buf_ptr + 16 + count * 8
  let item = ctx.alloc_local();
  if box_elem {
    emit_storage_value(ctx, &args[1], NativeValRepr::F64, &OpenStorage::Boxed)?;
  } else {
    emit_expr(ctx, &args[1])?;
  }
  ctx.emit(Instruction::LocalSet(item));
  if !box_elem {
    heap::emit_maybe_box_elem_for_target_desc(ctx, item, add_desc_local, new_desc);
  }

  let elem_addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(elem_addr));

  ctx.emit(Instruction::LocalGet(elem_addr));
  ctx.emit(Instruction::LocalGet(item));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));

  // Increment count:u32 @ 8
  let new_count = ctx.i32_offset(count, 1);
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::LocalGet(new_count));
  ctx.emit(Instruction::I32Store(mem_arg_i32(8)));

  // Return buf_ptr as f64
  ctx.ptr_to_f64(buf_ptr);
  Ok(())
}

/// `(&buf-list:concat buf list)` — append all list elements to buf
pub(super) fn emit_buf_list_concat(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "&buf-list:concat expects 2 args")?;
  let buf_ptr = emit_ptr_to_i32(ctx, &args[0])?;
  let list_ev = infer_wasm_evidence(ctx, &args[1]);
  let list_ty = expand_wasm_value_type(list_ev.scalar_origin.as_ref().unwrap_or(&list_ev.annotation));
  let already_boxed = super::storage_already_boxed_for_boxed_slot(&list_ev.storage);
  let box_tuple = !already_boxed
    && matches!(
      list_ty.as_ref(),
      CalcitTypeAnnotation::Tuple(slots) if slots.iter().any(super::elem_needs_recursive_boxing)
    );
  let elem_ty = match list_ty.as_ref() {
    CalcitTypeAnnotation::List(elem) => expand_wasm_value_type(elem),
    _ => list_ty.clone(),
  };
  if !already_boxed
    && !box_tuple
    && matches!(list_ty.as_ref(), CalcitTypeAnnotation::List(_))
    && !super::type_is_boxable_closed(&elem_ty)
  {
    return Err("E_WASM_NIL_TYPE_EVIDENCE: &buf-list:concat requires a closed or STRICT_BOXED list".into());
  }
  let list_ptr = if box_tuple {
    let boxed_f64 = ctx.alloc_local();
    emit_storage_value(
      ctx,
      &args[1],
      NativeValRepr::F64,
      &OpenStorage::ListOf(Box::new(OpenStorage::Boxed)),
    )?;
    ctx.emit(Instruction::LocalSet(boxed_f64));
    let ptr = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(boxed_f64));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::LocalSet(ptr));
    ptr
  } else {
    emit_ptr_to_i32(ctx, &args[1])?
  };

  let list_count = emit_load_container_count_i32(ctx, list_ptr);
  let list_desc = emit_load_container_kind_i32(ctx, list_ptr);
  let buf_desc = emit_load_container_kind_i32(ctx, buf_ptr);
  let new_desc = emit_join_slot_kind_i32(ctx, buf_desc, list_desc);

  // If buf_desc widened from PureScalar(tag) to STRICT_BOXED, box existing elements first.
  {
    let b_cur = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(buf_ptr));
    ctx.emit(Instruction::I32Load(mem_arg_i32(8)));
    ctx.emit(Instruction::LocalSet(b_cur));
    let base = emit_addr_offset(ctx, buf_ptr, 16);
    heap::emit_copy_f64_or_box_elems(ctx, base, base, b_cur, buf_desc, new_desc);
  }

  // Update elem_desc in place before/alongside copying.
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::LocalGet(new_desc));
  ctx.emit(Instruction::I32Store(mem_arg_i32(4)));

  // Loop: for i in 0..list_count, push list[i] to buf
  let i = ctx.alloc_i32(0);

  ctx.begin_block(); // break target
  ctx.begin_loop(); // continue target

  // if i >= list_count, break
  ctx.loop_exit_if_ge(i, list_count); // break

  // Load buf's count and capacity
  let b_count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(8)));
  ctx.emit(Instruction::LocalSet(b_count));

  let b_cap = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::LocalSet(b_cap));

  // if count >= capacity, grow
  ctx.emit(Instruction::LocalGet(b_count));
  ctx.emit(Instruction::LocalGet(b_cap));
  ctx.emit(Instruction::I32GeU);
  ctx.begin_block_if();
  {
    let new_cap = ctx.alloc_local_typed(ValType::I32);
    // new_cap = max(cap * 2, count + list_count)
    ctx.emit(Instruction::LocalGet(b_cap));
    ctx.emit(Instruction::I32Const(2));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::LocalSet(new_cap));

    // Ensure new_cap >= b_count + list_count
    let needed = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(b_count));
    ctx.emit(Instruction::LocalGet(list_count));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalSet(needed));

    ctx.emit(Instruction::LocalGet(new_cap));
    ctx.emit(Instruction::LocalGet(needed));
    ctx.emit(Instruction::I32LtU);
    ctx.begin_block_if();
    ctx.emit(Instruction::LocalGet(needed));
    ctx.emit(Instruction::LocalSet(new_cap));
    ctx.emit(Instruction::End);

    let new_size = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(new_cap));
    ctx.emit(Instruction::I32Const(2));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::LocalSet(new_size));

    let new_ptr = ctx.alloc_local_typed(ValType::I32);
    emit_bump_alloc_dynamic(ctx, new_size, new_ptr, "buf-list");

    emit_store_container_header(ctx, new_ptr, new_cap, new_desc);
    ctx.emit(Instruction::LocalGet(new_ptr));
    ctx.emit(Instruction::LocalGet(b_count));
    ctx.emit(Instruction::I32Store(mem_arg_i32(8)));
    ctx.emit(Instruction::LocalGet(new_ptr));
    ctx.emit(Instruction::I32Const(0));
    ctx.emit(Instruction::I32Store(mem_arg_i32(12)));

    let dst_base = emit_addr_offset(ctx, new_ptr, 16);
    let src_base = emit_addr_offset(ctx, buf_ptr, 16);
    emit_copy_f64_loop(ctx, dst_base, src_base, b_count);

    ctx.emit(Instruction::LocalGet(new_ptr));
    ctx.emit(Instruction::LocalSet(buf_ptr));
  }
  ctx.emit(Instruction::End); // end if (grow)

  // Reload count after possible grow
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(8)));
  ctx.emit(Instruction::LocalSet(b_count));

  // Load list[i]: list_ptr + 8 + i * 8 and box if widened to STRICT_BOXED.
  let list_elem = ctx.alloc_local();
  let list_elem_addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(list_ptr));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(list_elem_addr));
  ctx.emit(Instruction::LocalGet(list_elem_addr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(list_elem));
  heap::emit_maybe_box_elem_for_target_desc(ctx, list_elem, list_desc, new_desc);

  // Store list[i] at buf_ptr + 16 + b_count * 8
  let elem_addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::I32Const(16));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(b_count));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(elem_addr));

  ctx.emit(Instruction::LocalGet(elem_addr));
  ctx.emit(Instruction::LocalGet(list_elem));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));

  // Increment buf count:u32 @ 8
  let new_b_count = ctx.i32_offset(b_count, 1);
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::LocalGet(new_b_count));
  ctx.emit(Instruction::I32Store(mem_arg_i32(8)));

  // i++
  ctx.i32_inc(i);
  ctx.br_loop();

  ctx.end_block_loop();

  // Return buf_ptr
  ctx.ptr_to_f64(buf_ptr);
  Ok(())
}

/// `(&buf-list:to-list buf)` — freeze buf into an immutable list
pub(super) fn emit_buf_list_to_list(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&buf-list:to-list expects 1 arg")?;
  let buf_ptr = emit_ptr_to_i32(ctx, &args[0])?;

  // Load count:u32 @ 8 and elem_kind:u32 @ 4
  let count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(8)));
  ctx.emit(Instruction::LocalSet(count));
  let elem_kind = emit_load_container_kind_i32(ctx, buf_ptr);

  // Allocate a new list: (1 + count) slots
  let dst = emit_alloc_typed_list_dyn(ctx, count, elem_kind);

  // Copy data: dst+8 ← buf_ptr+16, count elements
  let dst_base = emit_addr_offset(ctx, dst, 8);
  let src_base = emit_addr_offset(ctx, buf_ptr, 16);
  emit_copy_f64_loop(ctx, dst_base, src_base, count);

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// `(&buf-list:count buf)` — return count as f64
pub(super) fn emit_buf_list_count(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&buf-list:count expects 1 arg")?;
  let buf_ptr = emit_ptr_to_i32(ctx, &args[0])?;
  ctx.emit(Instruction::LocalGet(buf_ptr));
  ctx.emit(Instruction::I32Load(mem_arg_i32(8))); // count:u32 is at offset 8
  ctx.emit(Instruction::F64ConvertI32U);
  Ok(())
}

/// Trap when a range length (f64 local) exceeds the eager range limit shared with
/// native and JS, so an oversized range fails before allocating (#1852).
fn emit_trap_if_range_too_long(ctx: &mut WasmGenCtx, len_f: u32) {
  ctx.emit(Instruction::LocalGet(len_f));
  ctx.emit(f64_const(calcit_core::builtins::MAX_RANGE_LEN as f64));
  ctx.emit(Instruction::F64Gt);
  ctx.begin_block_if();
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
}

/// Trap when the i32 condition on top of the stack is non-zero.
fn emit_trap_if(ctx: &mut WasmGenCtx) {
  ctx.begin_block_if();
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
}

/// Trap unless the f64 local is finite (NaN and both infinities fail `|x| < inf`).
fn emit_trap_unless_finite(ctx: &mut WasmGenCtx, x: u32) {
  ctx.emit(Instruction::LocalGet(x));
  ctx.emit(Instruction::F64Abs);
  ctx.emit(f64_const(f64::INFINITY));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Eqz);
  emit_trap_if(ctx);
}

/// Push the i32 "keep iterating" condition of a range loop: `cur < end` for a
/// positive step and `cur > end` for a negative one.
fn emit_range_continue(ctx: &mut WasmGenCtx, cur: u32, end: u32, step: u32) {
  ctx.emit(Instruction::LocalGet(cur));
  ctx.emit(Instruction::LocalGet(end));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::LocalGet(cur));
  ctx.emit(Instruction::LocalGet(end));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::LocalGet(step));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::Select);
}

/// `range n`, `range a b` or `range a b step` — eager list of numbers from `a`
/// (default 0) towards `b` by `step` (default 1).
///
/// Follows native `builtins::lists::range` and JS `range` exactly, trapping where
/// they raise: every argument must be finite; an empty interval returns `[]`;
/// otherwise the step must be non-zero and point from base to bound; the estimated
/// and actual lengths are bounded by `MAX_RANGE_LEN`; and a step too small to change
/// the current value traps. Elements are produced by repeated addition, like the
/// other backends, so fractional bounds and steps give the same values and length.
pub(super) fn emit_range(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.is_empty() || args.len() > 3 {
    return Err("range expects 1, 2, or 3 args".into());
  }

  let start = ctx.alloc_local();
  let end = ctx.alloc_local();
  let step = ctx.alloc_local();
  if args.len() == 1 {
    ctx.emit(f64_const(0.0));
    ctx.emit(Instruction::LocalSet(start));
    emit_expr(ctx, &args[0])?;
    ctx.emit(Instruction::LocalSet(end));
  } else {
    emit_expr(ctx, &args[0])?;
    ctx.emit(Instruction::LocalSet(start));
    emit_expr(ctx, &args[1])?;
    ctx.emit(Instruction::LocalSet(end));
  }
  if args.len() == 3 {
    emit_expr(ctx, &args[2])?;
  } else {
    ctx.emit(f64_const(1.0));
  }
  ctx.emit(Instruction::LocalSet(step));

  for x in [start, end, step] {
    emit_trap_unless_finite(ctx, x);
  }

  // Direction check, skipped for an empty interval (`range 3 3 0` is `[]`):
  // trap when start != end and (step == 0 or step points away from end).
  ctx.emit(Instruction::LocalGet(start));
  ctx.emit(Instruction::LocalGet(end));
  ctx.emit(Instruction::F64Ne);
  ctx.emit(Instruction::LocalGet(step));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::LocalGet(end));
  ctx.emit(Instruction::LocalGet(start));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::LocalGet(step));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::LocalGet(end));
  ctx.emit(Instruction::LocalGet(start));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::LocalGet(step));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Gt);
  ctx.emit(Instruction::I32And);
  ctx.emit(Instruction::I32Or);
  ctx.emit(Instruction::I32And);
  emit_trap_if(ctx);

  // Estimated length, checked before any iteration. A direct `end - start` can
  // overflow for finite endpoints with opposite signs, so those halves are
  // normalized separately (same formula as native and JS). For an empty interval
  // the estimate is 0 or NaN, and NaN fails the `>` check, so it never traps.
  let est = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(start));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::LocalGet(end));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Lt);
  ctx.emit(Instruction::I32Ne);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.emit(Instruction::LocalGet(start));
  ctx.emit(Instruction::F64Abs);
  ctx.emit(Instruction::LocalGet(step));
  ctx.emit(Instruction::F64Abs);
  ctx.emit(Instruction::F64Div);
  ctx.emit(Instruction::LocalGet(end));
  ctx.emit(Instruction::F64Abs);
  ctx.emit(Instruction::LocalGet(step));
  ctx.emit(Instruction::F64Abs);
  ctx.emit(Instruction::F64Div);
  ctx.emit(Instruction::F64Add);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(end));
  ctx.emit(Instruction::LocalGet(start));
  ctx.emit(Instruction::F64Sub);
  ctx.emit(Instruction::LocalGet(step));
  ctx.emit(Instruction::F64Div);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::F64Ceil);
  ctx.emit(Instruction::LocalSet(est));
  emit_trap_if_range_too_long(ctx, est);

  // Pass 1: count elements with the same repeated addition as the fill below,
  // trapping on the length limit or on a step that no longer advances.
  let cur = ctx.alloc_local();
  let next = ctx.alloc_local();
  let count = ctx.alloc_i32(0);
  ctx.emit(Instruction::LocalGet(start));
  ctx.emit(Instruction::LocalSet(cur));
  ctx.begin_block();
  ctx.begin_loop();
  emit_range_continue(ctx, cur, end, step);
  ctx.emit(Instruction::I32Eqz);
  ctx.br_if_exit();
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32Const(calcit_core::builtins::MAX_RANGE_LEN as i32));
  ctx.emit(Instruction::I32GeU);
  emit_trap_if(ctx);
  ctx.i32_inc(count);
  ctx.emit(Instruction::LocalGet(cur));
  ctx.emit(Instruction::LocalGet(step));
  ctx.emit(Instruction::F64Add);
  ctx.emit(Instruction::LocalSet(next));
  ctx.emit(Instruction::LocalGet(next));
  ctx.emit(Instruction::LocalGet(cur));
  ctx.emit(Instruction::F64Eq);
  emit_trap_if(ctx);
  ctx.emit(Instruction::LocalGet(next));
  ctx.emit(Instruction::LocalSet(cur));
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  let dst = emit_alloc_typed_list(ctx, count, ContainerSlotKind::PureScalar);
  let i = ctx.alloc_i32(0);
  ctx.emit(Instruction::LocalGet(start));
  ctx.emit(Instruction::LocalSet(cur));
  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i, count);
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(cur));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(cur));
  ctx.emit(Instruction::LocalGet(step));
  ctx.emit(Instruction::F64Add);
  ctx.emit(Instruction::LocalSet(cur));
  ctx.i32_inc(i);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// Two elements are considered equal when their f64 bit patterns are identical.
pub(super) fn emit_list_distinct(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(1, args, "&list:distinct expects 1 arg")?;
  let src = emit_ptr_to_i32(ctx, &args[0])?;
  let n = emit_load_container_count_i32(ctx, src);
  let elem_kind = emit_load_container_kind_i32(ctx, src);

  // Allocate output with same max capacity as input (over-alloc; count updated at end)
  let dst = emit_alloc_typed_list_dyn(ctx, n, elem_kind);

  let write_idx = ctx.alloc_i32(0);

  let i = ctx.alloc_i32(0);

  // Outer loop: iterate src elements
  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i, n);

  // elem = src[(1 + i) * 8]
  let elem = ctx.alloc_local();
  emit_list_load_elem(ctx, src, i);
  ctx.emit(Instruction::LocalSet(elem));

  // Inner loop: scan dst[0..write_idx) for elem
  let j = ctx.alloc_i32(0);
  let found = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(j, write_idx);

  // existing = dst[(1 + j) * 8]
  emit_list_load_elem(ctx, dst, j);
  ctx.emit(Instruction::LocalGet(elem));
  ctx.call_rt("__rt_value_equal");
  ctx.begin_block_if();
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::LocalSet(found));
  ctx.emit(Instruction::Br(2)); // exit inner block (ends inner loop)
  ctx.emit(Instruction::End);

  ctx.i32_inc(j);
  ctx.br_loop();
  ctx.end_block_loop();

  // If not found: dst[1 + write_idx] = elem; write_idx++
  ctx.emit(Instruction::LocalGet(found));
  ctx.emit(Instruction::I32Eqz);
  ctx.begin_block_if();
  {
    let write_addr = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(dst));
    ctx.emit(Instruction::LocalGet(write_idx));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::LocalSet(write_addr));
    ctx.emit(Instruction::LocalGet(write_addr));
    ctx.emit(Instruction::LocalGet(elem));
    ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
    ctx.i32_inc(write_idx);
  }
  ctx.emit(Instruction::End);

  ctx.i32_inc(i);
  ctx.br_loop();
  ctx.end_block_loop();

  // Update count field to actual write_idx
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::LocalGet(write_idx));
  ctx.emit(Instruction::I32Store(mem_arg_i32(0)));

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// Helper: append one element to a list given a pre-evaluated list f64 local and element f64 local.
/// Returns a new f64 local containing the new list pointer.
fn emit_append_from_local_desc(ctx: &mut WasmGenCtx, list_local: u32, elem_local: u32, add_desc: u32) -> u32 {
  let src = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(list_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(src));

  let old_count = emit_load_container_count_i32(ctx, src);
  let src_desc = emit_load_container_kind_i32(ctx, src);
  let out_desc = emit_join_slot_kind_with_const_i32(ctx, src_desc, add_desc);
  let add_desc_local = ctx.alloc_i32(add_desc as i32);
  let boxed_elem = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(elem_local));
  ctx.emit(Instruction::LocalSet(boxed_elem));
  heap::emit_maybe_box_elem_for_target_desc(ctx, boxed_elem, add_desc_local, out_desc);

  let new_count = ctx.i32_offset(old_count, 1);

  let dst = emit_alloc_typed_list_dyn(ctx, new_count, out_desc);

  let dst_base = emit_addr_offset(ctx, dst, 8);
  let src_base = emit_addr_offset(ctx, src, 8);
  heap::emit_copy_f64_or_box_elems(ctx, dst_base, src_base, old_count, src_desc, out_desc);

  // Store new element at dst[8 + old_count * 8]
  emit_list_store_elem(ctx, dst, old_count, boxed_elem);

  let result = ctx.alloc_local();
  ctx.ptr_to_f64(dst);
  ctx.emit(Instruction::LocalSet(result));
  result
}

/// `conj xs y0 y1 ...` — append one or more elements to a list.
pub(super) fn emit_conj(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  if args.len() < 2 {
    return Err("conj expects at least 2 args".into());
  }
  let acc = ctx.alloc_local();
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(acc));

  for arg in &args[1..] {
    let add_desc = ContainerSlotKind::infer_expr_slot_desc(ctx, arg);
    let elem = ctx.alloc_local();
    emit_expr(ctx, arg)?;
    ctx.emit(Instruction::LocalSet(elem));
    let new_acc = emit_append_from_local_desc(ctx, acc, elem, add_desc);
    ctx.emit(Instruction::LocalGet(new_acc));
    ctx.emit(Instruction::LocalSet(acc));
  }

  ctx.emit(Instruction::LocalGet(acc));
  Ok(())
}

/// Core loop body for `repeat x n` — local 0 = x (f64), local 1 = n (f64).
pub(super) fn emit_repeat_from_locals_desc(ctx: &mut WasmGenCtx, x_local: u32, n_local: u32, elem_desc: u32) -> Result<(), String> {
  let n_i32 = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(n_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(n_i32));

  let slots_i32 = ctx.i32_offset(n_i32, 1);
  let dst = emit_alloc_typed_container(ctx, n_i32, slots_i32, "list", elem_desc);

  let i = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i, n_i32);

  let addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(addr));
  ctx.emit(Instruction::LocalGet(addr));
  ctx.emit(Instruction::LocalGet(x_local));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));

  ctx.i32_inc(i);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  ctx.ptr_to_f64(dst);
  Ok(())
}

pub(super) fn emit_repeat_from_locals_typed(
  ctx: &mut WasmGenCtx,
  x_local: u32,
  n_local: u32,
  elem_kind: ContainerSlotKind,
) -> Result<(), String> {
  emit_repeat_from_locals_desc(ctx, x_local, n_local, elem_kind as u32)
}

/// `repeat x n` — call-site intercept: evaluate args and call body emitter.
pub(super) fn emit_repeat(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "repeat")?;
  let elem_desc = ContainerSlotKind::infer_expr_slot_desc(ctx, &args[0]);
  let x = ctx.alloc_local();
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(x));
  let n = ctx.alloc_local();
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(n));
  emit_repeat_from_locals_desc(ctx, x, n, elem_desc)
}

/// Core loop body for `interleave xs ys` — local 0 = xs (f64), local 1 = ys (f64).
pub(super) fn emit_interleave_from_locals(ctx: &mut WasmGenCtx, xs_f64: u32, ys_f64: u32) -> Result<(), String> {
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
  let out_kind = emit_join_slot_kind_i32(ctx, xs_kind, ys_kind);

  // min_count = min(xs_count, ys_count)
  let min_count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(xs_count));
  ctx.emit(Instruction::LocalGet(ys_count));
  ctx.emit(Instruction::LocalGet(xs_count));
  ctx.emit(Instruction::LocalGet(ys_count));
  ctx.emit(Instruction::I32LtU);
  ctx.emit(Instruction::Select);
  ctx.emit(Instruction::LocalSet(min_count));

  // result_count = 2 * min_count
  let result_count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(min_count));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::LocalSet(result_count));

  let dst = emit_alloc_typed_list_dyn(ctx, result_count, out_kind);

  let i = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i, min_count);

  // elem_xs = xs[(i+1)*8]
  let elem_xs = ctx.alloc_local();
  emit_list_load_elem(ctx, xs_ptr, i);
  ctx.emit(Instruction::LocalSet(elem_xs));
  heap::emit_maybe_box_elem_for_target_desc(ctx, elem_xs, xs_kind, out_kind);

  // elem_ys = ys[(i+1)*8]
  let elem_ys = ctx.alloc_local();
  emit_list_load_elem(ctx, ys_ptr, i);
  ctx.emit(Instruction::LocalSet(elem_ys));
  heap::emit_maybe_box_elem_for_target_desc(ctx, elem_ys, ys_kind, out_kind);

  // result[2*i] = elem_xs
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(elem_xs));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));

  // result[2*i+1] = elem_ys
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(elem_ys));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));

  ctx.i32_inc(i);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  ctx.ptr_to_f64(dst);
  Ok(())
}

/// `interleave xs ys` — call-site intercept.
pub(super) fn emit_interleave(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "interleave")?;
  let xs = ctx.alloc_local();
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(xs));
  let ys = ctx.alloc_local();
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(ys));
  emit_interleave_from_locals(ctx, xs, ys)
}

/// Core body for `join xs sep` (list join) — local 0 = xs (f64), local 1 = sep (f64).
pub(super) fn emit_join_from_locals_desc(ctx: &mut WasmGenCtx, xs_f64: u32, sep_f64: u32, sep_desc: u32) -> Result<(), String> {
  let xs_ptr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(xs_f64));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(xs_ptr));

  let count = emit_load_container_count_i32(ctx, xs_ptr);
  let xs_desc = emit_load_container_kind_i32(ctx, xs_ptr);
  let out_desc = emit_join_slot_kind_with_const_i32(ctx, xs_desc, sep_desc);
  let sep_desc_local = ctx.alloc_i32(sep_desc as i32);
  let boxed_sep = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(sep_f64));
  ctx.emit(Instruction::LocalSet(boxed_sep));
  heap::emit_maybe_box_elem_for_target_desc(ctx, boxed_sep, sep_desc_local, out_desc);

  // result_count = max(0, 2*count - 1) = if count == 0 then 0 else 2*count-1
  let result_count = ctx.alloc_local_typed(ValType::I32);
  // result_count = count == 0 ? 0 : 2*count - 1
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32Eq);
  ctx.begin_block_if();
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::LocalSet(result_count));
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(count));
  ctx.emit(Instruction::I32Const(2));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::LocalSet(result_count));
  ctx.emit(Instruction::End);

  let dst = emit_alloc_typed_list_dyn(ctx, result_count, out_desc);

  let i = ctx.alloc_i32(0);
  let write_idx = ctx.alloc_i32(0);

  ctx.begin_block();
  ctx.begin_loop();
  ctx.loop_exit_if_ge(i, count);

  // if i > 0: write sep at write_idx, write_idx++
  ctx.emit(Instruction::LocalGet(i));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32GtU);
  ctx.begin_block_if();
  let sep_addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::LocalGet(write_idx));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(sep_addr));
  ctx.emit(Instruction::LocalGet(sep_addr));
  ctx.emit(Instruction::LocalGet(boxed_sep));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  ctx.i32_inc(write_idx);
  ctx.emit(Instruction::End);

  // write xs[i] at write_idx, write_idx++
  let elem = ctx.alloc_local();
  emit_list_load_elem(ctx, xs_ptr, i);
  ctx.emit(Instruction::LocalSet(elem));
  heap::emit_maybe_box_elem_for_target_desc(ctx, elem, xs_desc, out_desc);
  let elem_addr = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::LocalGet(write_idx));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(elem_addr));
  ctx.emit(Instruction::LocalGet(elem_addr));
  ctx.emit(Instruction::LocalGet(elem));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  ctx.i32_inc(write_idx);

  ctx.i32_inc(i);
  ctx.emit(Instruction::Br(0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);

  ctx.ptr_to_f64(dst);
  Ok(())
}

pub(super) fn emit_join_from_locals_typed(
  ctx: &mut WasmGenCtx,
  xs_f64: u32,
  sep_f64: u32,
  sep_kind: ContainerSlotKind,
) -> Result<(), String> {
  emit_join_from_locals_desc(ctx, xs_f64, sep_f64, sep_kind as u32)
}

/// `join xs sep` — call-site intercept (list join).
pub(super) fn emit_join(ctx: &mut WasmGenCtx, args: &[Calcit]) -> Result<(), String> {
  expect_arity(2, args, "intersperse")?;
  let sep_desc = ContainerSlotKind::infer_expr_slot_desc(ctx, &args[1]);
  let xs = ctx.alloc_local();
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(xs));
  let sep = ctx.alloc_local();
  emit_expr(ctx, &args[1])?;
  ctx.emit(Instruction::LocalSet(sep));
  emit_join_from_locals_desc(ctx, xs, sep, sep_desc)
}

#[cfg(test)]
mod sort_tests {
  use super::*;

  fn empty_context() -> WasmGenCtx {
    WasmGenCtx::new(
      0,
      WasmCompileEnv {
        instances: Default::default(),
        function_value_dependencies: Default::default(),
        dyn_traits: Default::default(),
        fn_index: HashMap::new(),
        fn_arity: HashMap::new(),
        fn_has_rest: HashMap::new(),
        fn_signatures: HashMap::new(),
        has_boxed_json_scalars: true,
        runtime_fn_index: HashMap::new(),
        tag_index: HashMap::new(),
        struct_layouts: Default::default(),
        enum_layouts: Default::default(),
        string_pool: HashMap::new(),
        atom_globals: HashMap::new(),
        atom_is_scalar: HashMap::new(),
        value_imports: HashMap::new(),
        static_fn_defs: HashMap::new(),
        closures: Default::default(),
        host_imports: HashMap::new(),
        target: WasmTarget::Core,
        boundary: WasmBoundary::Native,
        world: WasiWorld::Command,
        wasi_http_stream: None,
        any_type_table: Default::default(),
      },
    )
  }

  #[test]
  fn sort_rejects_the_unsupported_total_order_form() {
    let error = emit_list_sort(&mut empty_context(), &[Calcit::Nil]).expect_err("one-argument sort must not compile as identity");
    assert!(error.contains("explicit 2-argument comparator"), "error: {error}");

    let make_typed_local = |type_info: Arc<CalcitTypeAnnotation>| {
      Calcit::Local(calcit_core::calcit::CalcitLocal {
        idx: 0,
        sym: Arc::from("xs"),
        info: Arc::new(calcit_core::calcit::CalcitSymbolInfo {
          at_ns: Arc::from("tests.sort"),
          at_def: Arc::from("test"),
        }),
        location: None,
        type_info,
      })
    };
    for unsupported_type in [
      Arc::new(CalcitTypeAnnotation::Dynamic),
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Dynamic))),
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Number),
        Arc::new(CalcitTypeAnnotation::Bool),
      ]))),
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![
        Arc::new(CalcitTypeAnnotation::Bool),
        Arc::new(CalcitTypeAnnotation::Nil),
      ]))),
    ] {
      let mut ctx = empty_context();
      ctx.locals.insert("xs".into(), 0);
      ctx
        .local_types
        .insert("xs".into(), WasmTypeEvidence::contract(unsupported_type.clone()));
      let error = emit_list_sort(&mut ctx, &[make_typed_local(unsupported_type)])
        .expect_err("dynamic and heterogeneous tuple default sorting must require an explicit comparator");
      assert!(error.contains("explicit 2-argument comparator"), "error: {error}");
    }

    for tag_sort_type in [
      Arc::new(CalcitTypeAnnotation::List(Arc::new(CalcitTypeAnnotation::Tag))),
      Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![Arc::new(CalcitTypeAnnotation::Tag)]))),
    ] {
      let mut tag_ctx = empty_context();
      tag_ctx.tag_index.insert("list".into(), 1);
      tag_ctx.runtime_fn_index.insert("__rt_copy_f64_slots".into(), 0);
      tag_ctx.locals.insert("xs".into(), 0);
      tag_ctx
        .local_types
        .insert("xs".into(), WasmTypeEvidence::contract(tag_sort_type.clone()));
      emit_list_sort(&mut tag_ctx, &[make_typed_local(tag_sort_type)])
        .expect("list/tuple of tags should support 1-argument default sort in wasm");
    }

    // Proven numeric tuples (including integers in the heap address range such
    // as 16392/16393) must emit direct numeric comparison without probing the
    // "string" heap header tag.
    let mut num_ctx = empty_context();
    num_ctx.tag_index.insert("list".into(), 1);
    num_ctx.runtime_fn_index.insert("__rt_copy_f64_slots".into(), 0);
    let numeric_tuple = Calcit::from(vec![
      Calcit::Proc(CalcitProc::List),
      Calcit::Number(16392.0),
      Calcit::Number(16393.0),
    ]);
    emit_list_sort(&mut num_ctx, &[numeric_tuple]).expect("proven numeric tuple default sort must not probe string heap headers");
  }
}
