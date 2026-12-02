use super::*;

pub(super) fn emit_method_invoke(ctx: &mut WasmGenCtx, name: &str, args: &[Calcit]) -> Result<(), String> {
  if args.is_empty() {
    return Err(format!("method .{name} expects at least 1 operand"));
  }

  let static_kind = static_receiver_kind(ctx, &args[0]);

  if name == "includes?" && static_kind == Some("map") {
    return maps::emit_map_includes(ctx, args);
  }
  if name == "assoc" && static_kind == Some("enum") {
    return structs::emit_enum_assoc(ctx, args);
  }

  let receiver_boxed = {
    let ev = infer_wasm_evidence(ctx, &args[0]);
    matches!(&ev.storage, OpenStorage::Boxed)
      || matches!(&ev.storage, OpenStorage::ListOf(inner) if matches!(inner.as_ref(), OpenStorage::Boxed))
  };

  let receiver = ctx.alloc_local();
  emit_expr(ctx, &args[0])?;
  ctx.emit(Instruction::LocalSet(receiver));

  let extra_locals: Vec<u32> = args[1..]
    .iter()
    .map(|arg| {
      let local = ctx.alloc_local();
      emit_expr(ctx, arg)?;
      ctx.emit(Instruction::LocalSet(local));
      Ok(local)
    })
    .collect::<Result<_, String>>()?;

  match name {
    "empty" => {
      if !extra_locals.is_empty() {
        return Err("method .empty expects 0 arguments".into());
      }
      emit_method_empty_value(ctx, receiver, static_kind)
    }
    "empty?" => {
      if !extra_locals.is_empty() {
        return Err("method .empty? expects 0 arguments".into());
      }
      emit_method_empty_question(ctx, receiver, static_kind)
    }
    "count" => {
      if !extra_locals.is_empty() {
        return Err("method .count expects 0 arguments".into());
      }
      emit_method_count(ctx, receiver, static_kind)
    }
    "first" => {
      if !extra_locals.is_empty() {
        return Err("method .first expects 0 arguments".into());
      }
      emit_method_first(ctx, receiver, receiver_boxed, static_kind)
    }
    "rest" => {
      if !extra_locals.is_empty() {
        return Err("method .rest expects 0 arguments".into());
      }
      emit_method_rest(ctx, receiver, static_kind)
    }
    "nth" => {
      if extra_locals.len() != 1 {
        return Err("method .nth expects 1 argument".into());
      }
      let idx_local = if infer_wasm_evidence(ctx, &args[1]).storage == OpenStorage::Boxed {
        let unboxed = ctx.alloc_local();
        equality::emit_unbox_boxed_number_local(ctx, extra_locals[0]);
        ctx.emit(Instruction::LocalSet(unboxed));
        unboxed
      } else {
        extra_locals[0]
      };
      emit_method_nth(ctx, receiver, idx_local, receiver_boxed, static_kind)
    }
    "get" => {
      if extra_locals.len() != 1 {
        return Err("method .get expects 1 argument".into());
      }
      let key_desc = heap::emit_normalize_expr_slot_desc(ctx, &args[1], extra_locals[0]);
      emit_method_get_with_kind(ctx, receiver, extra_locals[0], key_desc, receiver_boxed, static_kind)
    }
    "contains?" => {
      if extra_locals.len() != 1 {
        return Err("method .contains? expects 1 argument".into());
      }
      let receiver_type = infer_wasm_static_type(ctx, &args[0]);
      let key_type = infer_wasm_static_type(ctx, &args[1]);
      if enum_contains_has_open_key(receiver_type.as_deref(), key_type.as_deref()) {
        return Err("E_WASM_NIL_TYPE_EVIDENCE: Enum .contains? requires concrete key type evidence before scalar erasure".into());
      }
      let key_desc = heap::emit_normalize_expr_slot_desc(ctx, &args[1], extra_locals[0]);
      let key_boxed = infer_wasm_evidence(ctx, &args[1]).storage == OpenStorage::Boxed;
      let number_key = key_type.is_some_and(|annotation| annotation.is_proven_for(&CalcitTypeAnnotation::Number));
      emit_method_contains(ctx, receiver, extra_locals[0], key_desc, number_key, key_boxed, static_kind)
    }
    "includes?" => {
      if extra_locals.len() != 1 {
        return Err("method .includes? expects 1 argument".into());
      }
      let target_desc = heap::emit_normalize_expr_slot_desc(ctx, &args[1], extra_locals[0]);
      emit_method_includes(ctx, receiver, extra_locals[0], target_desc, static_kind)
    }
    "min" => {
      if !extra_locals.is_empty() {
        return Err("method .min expects 0 arguments".into());
      }
      emit_method_extreme(ctx, receiver, true, static_kind)
    }
    "max" => {
      if !extra_locals.is_empty() {
        return Err("method .max expects 0 arguments".into());
      }
      emit_method_extreme(ctx, receiver, false, static_kind)
    }
    "assoc" => {
      if extra_locals.len() != 2 {
        return Err("method .assoc expects 2 arguments".into());
      }
      let key_desc = heap::emit_normalize_expr_slot_desc(ctx, &args[1], extra_locals[0]);
      let val_desc = heap::emit_normalize_expr_slot_desc(ctx, &args[2], extra_locals[1]);
      let key_boxed = infer_wasm_evidence(ctx, &args[1]).storage == OpenStorage::Boxed;
      emit_method_assoc_with_kind(
        ctx,
        receiver,
        extra_locals[0],
        extra_locals[1],
        (key_desc, val_desc),
        key_boxed,
        static_kind,
      )
    }
    // .deref — for atom/ref types; falls through when not a ref (return receiver as-is).
    "deref" => {
      if !extra_locals.is_empty() {
        return Err("method .deref expects 0 arguments".into());
      }
      ctx.emit(Instruction::LocalGet(receiver));
      Ok(())
    }
    // .to-list — nil → empty list; otherwise return receiver as-is (already a list).
    "to-list" => {
      if !extra_locals.is_empty() {
        return Err("method .to-list expects 0 arguments".into());
      }
      match static_kind {
        Some("nil") => return emit_list_new(ctx, &[]),
        Some("list") => {
          ctx.emit(Instruction::LocalGet(receiver));
          return Ok(());
        }
        _ => {}
      }
      let result = ctx.alloc_local();
      ctx.emit(Instruction::LocalGet(receiver));
      ctx.emit(Instruction::LocalSet(result));
      // if receiver is nil (0.0): allocate and return empty list
      ctx.emit(Instruction::LocalGet(receiver));
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::F64Eq);
      ctx.begin_block_if();
      emit_list_new(ctx, &[])?;
      ctx.emit(Instruction::LocalSet(result));
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::LocalGet(result));
      Ok(())
    }
    // .to-map — nil → empty map; otherwise return receiver as-is (already a map).
    "to-map" => {
      if !extra_locals.is_empty() {
        return Err("method .to-map expects 0 arguments".into());
      }
      match static_kind {
        Some("nil") => return emit_map_new(ctx, &[]),
        Some("map") => {
          ctx.emit(Instruction::LocalGet(receiver));
          return Ok(());
        }
        _ => {}
      }
      let result = ctx.alloc_local();
      ctx.emit(Instruction::LocalGet(receiver));
      ctx.emit(Instruction::LocalSet(result));
      // if receiver is nil (0.0): allocate and return empty map
      ctx.emit(Instruction::LocalGet(receiver));
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::F64Eq);
      ctx.begin_block_if();
      emit_map_new(ctx, &[])?;
      ctx.emit(Instruction::LocalSet(result));
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::LocalGet(result));
      Ok(())
    }
    // .filter f — fallback for non-list types; return nil (0.0).
    // List case is handled before this branch in the definition.
    "filter" => {
      ctx.emit(f64_const(0.0));
      Ok(())
    }
    // .map f — fallback for non-list/non-set types (e.g., maps); return nil (0.0).
    // List case is handled via the `map` HOF interceptor before reaching here.
    "map" => {
      ctx.emit(f64_const(0.0));
      Ok(())
    }
    // .display-by radix — number radix formatting; delegates to &number:display-by runtime.
    "display-by" => {
      if extra_locals.len() != 1 {
        return Err("method .display-by expects 1 argument (radix)".into());
      }
      ctx.emit(Instruction::LocalGet(receiver)); // value
      ctx.emit(Instruction::LocalGet(extra_locals[0])); // radix
      ctx.call_rt("__rt_display_by");
      Ok(())
    }
    // .format decimals — fixed-decimal number formatting; delegates to &number:format runtime.
    "format" => {
      if extra_locals.len() != 1 {
        return Err("method .format expects 1 argument (decimals)".into());
      }
      ctx.emit(Instruction::LocalGet(receiver)); // value
      ctx.emit(Instruction::LocalGet(extra_locals[0])); // decimals
      ctx.call_rt("__rt_number_format");
      Ok(())
    }
    // .blank? — true if all chars are whitespace
    "blank?" => {
      if !extra_locals.is_empty() {
        return Err("method .blank? expects 0 arguments".into());
      }
      ctx.emit(Instruction::LocalGet(receiver));
      ctx.call_rt("__rt_blank");
      Ok(())
    }
    // .get-char-code — Unicode code point of first character
    "get-char-code" => {
      if !extra_locals.is_empty() {
        return Err("method .get-char-code expects 0 arguments".into());
      }
      // emit_get_char_code needs args slice; use a quick inline approach:
      // load receiver, convert to ptr, decode UTF-8
      let ptr = ctx.alloc_local_typed(wasm_encoder::ValType::I32);
      ctx.emit(Instruction::LocalGet(receiver));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::LocalSet(ptr));
      let content = ctx.alloc_local_typed(wasm_encoder::ValType::I32);
      ctx.emit(Instruction::LocalGet(ptr));
      ctx.emit(Instruction::I32Const(8));
      ctx.emit(Instruction::I32Add);
      ctx.emit(Instruction::LocalSet(content));
      let b0 = ctx.alloc_local_typed(wasm_encoder::ValType::I32);
      ctx.emit(Instruction::LocalGet(content));
      ctx.emit(Instruction::I32Load8U(super::mem_arg_byte(0)));
      ctx.emit(Instruction::LocalSet(b0));
      super::strings::emit_assert_single_char_utf8(ctx, ptr, b0);
      let result = ctx.alloc_local_typed(wasm_encoder::ValType::I32);
      // ASCII fast path
      ctx.emit(Instruction::LocalGet(b0));
      ctx.emit(Instruction::I32Const(0x80));
      ctx.emit(Instruction::I32LtU);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
      ctx.emit(Instruction::LocalGet(b0));
      ctx.emit(Instruction::LocalSet(result));
      ctx.emit(Instruction::Else);
      // 2-byte
      ctx.emit(Instruction::LocalGet(b0));
      ctx.emit(Instruction::I32Const(0xE0));
      ctx.emit(Instruction::I32LtU);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
      {
        let b1 = ctx.alloc_local_typed(wasm_encoder::ValType::I32);
        ctx.emit(Instruction::LocalGet(content));
        ctx.emit(Instruction::I32Load8U(super::mem_arg_byte(1)));
        ctx.emit(Instruction::LocalSet(b1));
        ctx.emit(Instruction::LocalGet(b0));
        ctx.emit(Instruction::I32Const(0x1F));
        ctx.emit(Instruction::I32And);
        ctx.emit(Instruction::I32Const(6));
        ctx.emit(Instruction::I32Shl);
        ctx.emit(Instruction::LocalGet(b1));
        ctx.emit(Instruction::I32Const(0x3F));
        ctx.emit(Instruction::I32And);
        ctx.emit(Instruction::I32Or);
        ctx.emit(Instruction::LocalSet(result));
      }
      ctx.emit(Instruction::Else);
      // 3-byte
      ctx.emit(Instruction::LocalGet(b0));
      ctx.emit(Instruction::I32Const(0xF0));
      ctx.emit(Instruction::I32LtU);
      ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
      {
        let b1 = ctx.alloc_local_typed(wasm_encoder::ValType::I32);
        let b2 = ctx.alloc_local_typed(wasm_encoder::ValType::I32);
        ctx.emit(Instruction::LocalGet(content));
        ctx.emit(Instruction::I32Load8U(super::mem_arg_byte(1)));
        ctx.emit(Instruction::LocalSet(b1));
        ctx.emit(Instruction::LocalGet(content));
        ctx.emit(Instruction::I32Load8U(super::mem_arg_byte(2)));
        ctx.emit(Instruction::LocalSet(b2));
        ctx.emit(Instruction::LocalGet(b0));
        ctx.emit(Instruction::I32Const(0x0F));
        ctx.emit(Instruction::I32And);
        ctx.emit(Instruction::I32Const(12));
        ctx.emit(Instruction::I32Shl);
        ctx.emit(Instruction::LocalGet(b1));
        ctx.emit(Instruction::I32Const(0x3F));
        ctx.emit(Instruction::I32And);
        ctx.emit(Instruction::I32Const(6));
        ctx.emit(Instruction::I32Shl);
        ctx.emit(Instruction::I32Or);
        ctx.emit(Instruction::LocalGet(b2));
        ctx.emit(Instruction::I32Const(0x3F));
        ctx.emit(Instruction::I32And);
        ctx.emit(Instruction::I32Or);
        ctx.emit(Instruction::LocalSet(result));
      }
      ctx.emit(Instruction::Else);
      {
        // 4-byte
        let b1 = ctx.alloc_local_typed(wasm_encoder::ValType::I32);
        let b2 = ctx.alloc_local_typed(wasm_encoder::ValType::I32);
        let b3 = ctx.alloc_local_typed(wasm_encoder::ValType::I32);
        ctx.emit(Instruction::LocalGet(content));
        ctx.emit(Instruction::I32Load8U(super::mem_arg_byte(1)));
        ctx.emit(Instruction::LocalSet(b1));
        ctx.emit(Instruction::LocalGet(content));
        ctx.emit(Instruction::I32Load8U(super::mem_arg_byte(2)));
        ctx.emit(Instruction::LocalSet(b2));
        ctx.emit(Instruction::LocalGet(content));
        ctx.emit(Instruction::I32Load8U(super::mem_arg_byte(3)));
        ctx.emit(Instruction::LocalSet(b3));
        ctx.emit(Instruction::LocalGet(b0));
        ctx.emit(Instruction::I32Const(0x07));
        ctx.emit(Instruction::I32And);
        ctx.emit(Instruction::I32Const(18));
        ctx.emit(Instruction::I32Shl);
        ctx.emit(Instruction::LocalGet(b1));
        ctx.emit(Instruction::I32Const(0x3F));
        ctx.emit(Instruction::I32And);
        ctx.emit(Instruction::I32Const(12));
        ctx.emit(Instruction::I32Shl);
        ctx.emit(Instruction::I32Or);
        ctx.emit(Instruction::LocalGet(b2));
        ctx.emit(Instruction::I32Const(0x3F));
        ctx.emit(Instruction::I32And);
        ctx.emit(Instruction::I32Const(6));
        ctx.emit(Instruction::I32Shl);
        ctx.emit(Instruction::I32Or);
        ctx.emit(Instruction::LocalGet(b3));
        ctx.emit(Instruction::I32Const(0x3F));
        ctx.emit(Instruction::I32And);
        ctx.emit(Instruction::I32Or);
        ctx.emit(Instruction::LocalSet(result));
      }
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::End);
      ctx.emit(Instruction::LocalGet(result));
      ctx.emit(Instruction::F64ConvertI32U);
      Ok(())
    }
    // .parse-float — parse string as decimal number
    "parse-float" => {
      if !extra_locals.is_empty() {
        return Err("method .parse-float expects 0 arguments".into());
      }
      ctx.emit(Instruction::LocalGet(receiver));
      ctx.call_rt("__rt_parse_float");
      Ok(())
    }
    // .split pat — split string by pattern, return list of non-empty pieces
    "split" => {
      if extra_locals.len() != 1 {
        return Err("method .split expects 1 argument (pattern)".into());
      }
      let s = ctx.alloc_local_typed(ValType::I32);
      let pat = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(receiver));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::LocalSet(s));
      ctx.emit(Instruction::LocalGet(extra_locals[0]));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::LocalSet(pat));
      ctx.emit(Instruction::LocalGet(s));
      ctx.emit(Instruction::LocalGet(pat));
      ctx.call_rt("__rt_str_split");
      ctx.emit(Instruction::F64ConvertI32U);
      Ok(())
    }
    // .split-lines — split string by '\n', return list of strings
    "split-lines" => {
      if !extra_locals.is_empty() {
        return Err("method .split-lines expects 0 arguments".into());
      }
      let s = ctx.alloc_local_typed(ValType::I32);
      ctx.emit(Instruction::LocalGet(receiver));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::LocalSet(s));
      // build "\n" string inline
      let one = ctx.alloc_i32(1);
      let (ptr_nl, cont_nl) = super::strings::emit_str_alloc(ctx, one);
      ctx.emit(Instruction::LocalGet(cont_nl));
      ctx.emit(Instruction::I32Const(0x0A));
      ctx.emit(Instruction::I32Store8(super::mem_arg_byte(0)));
      ctx.emit(Instruction::LocalGet(s));
      ctx.emit(Instruction::LocalGet(ptr_nl));
      ctx.call_rt("__rt_str_split");
      ctx.emit(Instruction::F64ConvertI32U);
      Ok(())
    }
    _ => Err(format!("E_WASM_UNSUPPORTED: unsupported invoke method in WASM: .{name}")),
  }
}

fn static_receiver_kind(ctx: &WasmGenCtx, expr: &Calcit) -> Option<&'static str> {
  let annotation = super::infer_wasm_static_type(ctx, expr)?;
  let expanded = super::expand_wasm_value_type(&annotation);
  super::proven_disjoint_value_kind(&expanded)
}

pub(super) fn emit_type_of_local(ctx: &mut WasmGenCtx, value_local: u32) {
  let number_tag = get_type_tag(ctx, "number");
  let is_valid_ptr = emit_is_heap_value(ctx, value_local);

  if let Some(&closure_tag) = ctx.tag_index.get("closure") {
    let fn_tag = get_type_tag(ctx, "fn");
    let tag_local = ctx.alloc_local_typed(ValType::I32);
    ctx.emit(Instruction::LocalGet(is_valid_ptr));
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    ctx.emit(Instruction::LocalGet(value_local));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::I32Const(4));
    ctx.emit(Instruction::I32Sub);
    ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
    ctx.emit(Instruction::LocalTee(tag_local));
    ctx.emit(Instruction::I32Const(closure_tag as i32));
    ctx.emit(Instruction::I32Eq);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    ctx.emit(f64_const(fn_tag));
    ctx.emit(Instruction::Else);
    ctx.emit(Instruction::LocalGet(tag_local));
    ctx.emit(Instruction::F64ConvertI32U);
    ctx.emit(Instruction::End);
    ctx.emit(Instruction::Else);
    ctx.emit(f64_const(number_tag));
    ctx.emit(Instruction::End);
  } else {
    ctx.emit(Instruction::LocalGet(is_valid_ptr));
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    ctx.emit(Instruction::LocalGet(value_local));
    ctx.emit(Instruction::I32TruncF64U);
    ctx.emit(Instruction::I32Const(4));
    ctx.emit(Instruction::I32Sub);
    ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
    ctx.emit(Instruction::F64ConvertI32U);
    ctx.emit(Instruction::Else);
    ctx.emit(f64_const(number_tag));
    ctx.emit(Instruction::End);
  }
}

fn emit_heap_count_from_local(ctx: &mut WasmGenCtx, receiver_local: u32) {
  ctx.emit(Instruction::LocalGet(receiver_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
}

fn emit_struct_header_count_f64(ctx: &mut WasmGenCtx, receiver_local: u32) {
  ctx.emit(Instruction::LocalGet(receiver_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
  ctx.emit(Instruction::F64ConvertI32U);
}

fn emit_enum_header_count_f64(ctx: &mut WasmGenCtx, receiver_local: u32) {
  ctx.emit(Instruction::LocalGet(receiver_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::I32Load16U(mem_arg_i16(0)));
  ctx.emit(Instruction::F64ConvertI32U);
}

fn emit_list_nth_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, index_local: u32, box_read: bool) {
  let ptr = emit_ptr_local_from_receiver(ctx, receiver_local);
  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  if box_read {
    let val = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(val));
    heap::emit_box_list_elem_from_ptr(ctx, ptr, val);
    ctx.emit(Instruction::LocalGet(val));
  }
}

fn emit_list_first_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, box_read: bool) {
  let ptr = emit_ptr_local_from_receiver(ctx, receiver_local);
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::F64Load(mem_arg_f64(8)));
  if box_read {
    let val = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(val));
    heap::emit_box_list_elem_from_ptr(ctx, ptr, val);
    ctx.emit(Instruction::LocalGet(val));
  }
}

fn emit_list_rest_from_local(ctx: &mut WasmGenCtx, receiver_local: u32) {
  let src = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(receiver_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(src));

  let old_count = emit_load_container_count_i32(ctx, src);
  let elem_kind = emit_load_container_kind_i32(ctx, src);
  let new_count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(old_count));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Sub);
  ctx.emit(Instruction::LocalSet(new_count));

  let total_slots = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(new_count));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(total_slots));

  let dst = emit_alloc_typed_container_dyn(ctx, new_count, total_slots, "list", elem_kind);
  let dst_base = emit_addr_offset(ctx, dst, 8);
  let src_base = emit_addr_offset(ctx, src, 16);
  emit_copy_f64_loop(ctx, dst_base, src_base, new_count);

  ctx.ptr_to_f64(dst);
}

fn emit_enum_nth_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, index_local: u32) {
  let ptr_local = emit_ptr_local_from_receiver(ctx, receiver_local);
  let idx_local = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(idx_local));
  ctx.emit(Instruction::LocalGet(idx_local));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::I32Load(mem_arg_i32(4)));
  ctx.emit(Instruction::F64ConvertI32U);
  ctx.emit(Instruction::Else);
  if ctx.enum_layouts.max_layout_id > 0 {
    ctx.emit(Instruction::LocalGet(ptr_local));
    ctx.emit(Instruction::LocalGet(idx_local));
    ctx.emit(Instruction::I32Const(1));
    ctx.emit(Instruction::I32Sub);
    ctx.call_rt("__rt_enum_load_payload");
  } else {
    ctx.emit(Instruction::LocalGet(ptr_local));
    ctx.emit(Instruction::LocalGet(idx_local));
    ctx.emit(Instruction::I32Const(8));
    ctx.emit(Instruction::I32Mul);
    ctx.emit(Instruction::I32Add);
    ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  }
  ctx.emit(Instruction::End);
}

fn emit_map_get_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, key_local: u32, key_desc: u32, box_read: bool) {
  let fn_idx = *ctx
    .runtime_fn_index
    .get("__rt_map_get_value_typed")
    .expect("runtime helper __rt_map_get_value_typed must exist");
  let ptr = emit_ptr_local_from_receiver(ctx, receiver_local);
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::LocalGet(key_local));
  ctx.emit(Instruction::I32Const(key_desc as i32));
  ctx.emit(Instruction::Call(fn_idx));
  if box_read {
    let val = ctx.alloc_local();
    ctx.emit(Instruction::LocalSet(val));
    heap::emit_box_map_value_from_ptr(ctx, ptr, val);
    ctx.emit(Instruction::LocalGet(val));
  }
}

fn emit_ptr_local_from_receiver(ctx: &mut WasmGenCtx, receiver_local: u32) -> u32 {
  let ptr_local = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(receiver_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(ptr_local));
  ptr_local
}

fn emit_list_contains_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, index_local: u32, key_boxed: bool) {
  let ptr_local = emit_ptr_local_from_receiver(ctx, receiver_local);
  let count_local = emit_load_container_count_i32(ctx, ptr_local);
  let unboxed_index = if key_boxed {
    let idx = ctx.alloc_local();
    equality::emit_unbox_boxed_number_local(ctx, index_local);
    ctx.emit(Instruction::LocalSet(idx));
    idx
  } else {
    index_local
  };
  emit_list_index_in_bounds_from_locals(ctx, count_local, unboxed_index);
}

fn emit_list_includes_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, target_local: u32) {
  let ptr_local = emit_ptr_local_from_receiver(ctx, receiver_local);
  let count_local = emit_load_container_count_i32(ctx, ptr_local);
  let result_local = ctx.alloc_local();
  let index_local = ctx.alloc_local_typed(ValType::I32);

  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::LocalSet(result_local));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::LocalSet(index_local));

  ctx.emit(Instruction::Block(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Loop(wasm_encoder::BlockType::Empty));

  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(Instruction::LocalGet(count_local));
  ctx.emit(Instruction::I32GeU);
  ctx.emit(Instruction::BrIf(1));

  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(target_local));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(f64_const(1.0));
  ctx.emit(Instruction::LocalSet(result_local));
  ctx.emit(Instruction::Br(2));
  ctx.emit(Instruction::End);

  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(index_local));
  ctx.emit(Instruction::Br(0));

  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalGet(result_local));
}

fn emit_map_contains_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, key_local: u32, key_desc: u32) {
  let ptr_local = emit_ptr_local_from_receiver(ctx, receiver_local);
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::LocalGet(key_local));
  ctx.emit(Instruction::I32Const(key_desc as i32));
  ctx.call_rt("__rt_map_contains_key_typed");
  let found_idx = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalSet(found_idx));
  ctx.emit(f64_const(1.0));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::LocalGet(found_idx));
  ctx.emit(Instruction::Select);
}

fn emit_map_includes_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, target_local: u32, target_desc: u32) {
  let ptr_local = emit_ptr_local_from_receiver(ctx, receiver_local);
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::LocalGet(target_local));
  ctx.emit(Instruction::I32Const(target_desc as i32));
  ctx.call_rt("__rt_map_contains_value");
  ctx.emit(Instruction::F64ConvertI32U);
}

fn emit_set_includes_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, target_local: u32, target_desc: u32) {
  let ptr_local = emit_ptr_local_from_receiver(ctx, receiver_local);
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::LocalGet(target_local));
  ctx.emit(Instruction::I32Const(target_desc as i32));
  ctx.call_rt("__rt_set_find_elem_typed");
  let found_idx = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalSet(found_idx));
  ctx.emit(f64_const(1.0));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::LocalGet(found_idx));
  ctx.emit(Instruction::I32Const(-1));
  ctx.emit(Instruction::I32Ne);
  ctx.emit(Instruction::Select);
}

fn emit_sequence_extreme_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, use_min: bool) {
  let ptr_local = emit_ptr_local_from_receiver(ctx, receiver_local);
  let count_local = emit_load_container_count_i32(ctx, ptr_local);
  let best_local = ctx.alloc_local();
  let index_local = ctx.alloc_local_typed(ValType::I32);

  ctx.emit(Instruction::LocalGet(count_local));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::Else);

  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::F64Load(mem_arg_f64(8)));
  ctx.emit(Instruction::LocalSet(best_local));

  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::LocalSet(index_local));

  ctx.emit(Instruction::Block(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::Loop(wasm_encoder::BlockType::Empty));

  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(Instruction::LocalGet(count_local));
  ctx.emit(Instruction::I32GeU);
  ctx.emit(Instruction::BrIf(1));

  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalGet(best_local));
  if use_min {
    ctx.emit(Instruction::F64Lt);
  } else {
    ctx.emit(Instruction::F64Gt);
  }
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Empty));
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::LocalSet(best_local));
  ctx.emit(Instruction::End);

  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(index_local));
  ctx.emit(Instruction::Br(0));

  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::LocalGet(best_local));
  ctx.emit(Instruction::End);
}

fn emit_sequence_extreme_option_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, use_min: bool) -> Result<(), String> {
  let ptr_local = emit_ptr_local_from_receiver(ctx, receiver_local);
  let count_local = emit_load_container_count_i32(ctx, ptr_local);
  ctx.emit(Instruction::LocalGet(count_local));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_option_enum(ctx, None)?;
  ctx.emit(Instruction::Else);
  emit_sequence_extreme_from_local(ctx, receiver_local, use_min);
  let value_local = ctx.alloc_local();
  ctx.emit(Instruction::LocalSet(value_local));
  emit_option_enum(ctx, Some(value_local))?;
  ctx.emit(Instruction::End);
  Ok(())
}

/// Allocates a 1-byte string containing the byte at (receiver+8+idx) and returns f64 ptr.
/// Emits an inline If/Else that returns nil (0.0) when idx is out-of-range.
fn emit_str_nth_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, index_local: u32) {
  let str_len = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(receiver_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(str_len));

  let idx = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(index_local));
  ctx.emit(Instruction::I32TruncF64S);
  ctx.emit(Instruction::LocalSet(idx));

  // idx < 0 → nil
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Const(0));
  ctx.emit(Instruction::I32LtS);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::Else);
  // idx >= str_len → nil
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::LocalGet(str_len));
  ctx.emit(Instruction::I32GeU);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::Else);

  let ptr = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, 16, ptr, "string"); // 8 byte_len + 8 (1 byte padded to 8)
  // write byte_len = 1
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(f64_const(1.0));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  // write the byte
  let byte = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(receiver_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::I32Const(8)); // skip byte_len field
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(idx));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::I32Load8U(mem_arg_byte(0)));
  ctx.emit(Instruction::LocalSet(byte));
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(8)); // content base offset
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(byte));
  ctx.emit(Instruction::I32Store8(mem_arg_byte(0)));
  ctx.ptr_to_f64(ptr);

  ctx.emit(Instruction::End); // end inner else
  ctx.emit(Instruction::End); // end outer else
}

/// Returns a 1-byte string for the first byte of a string, or nil if empty.
fn emit_str_first_from_local(ctx: &mut WasmGenCtx, receiver_local: u32) {
  let str_len = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(receiver_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::F64Load(mem_arg_f64(0)));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(str_len));

  // empty → nil
  ctx.emit(Instruction::LocalGet(str_len));
  ctx.emit(Instruction::I32Eqz);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::Else);

  let ptr = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, 16, ptr, "string");
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(f64_const(1.0));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  let byte = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(receiver_local));
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::I32Load8U(mem_arg_byte(8))); // first byte after byte_len field
  ctx.emit(Instruction::LocalSet(byte));
  ctx.emit(Instruction::LocalGet(ptr));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(byte));
  ctx.emit(Instruction::I32Store8(mem_arg_byte(0)));
  ctx.ptr_to_f64(ptr);

  ctx.emit(Instruction::End); // end else
}

fn emit_empty_string(ctx: &mut WasmGenCtx) {
  let ptr_local = ctx.alloc_local_typed(ValType::I32);
  emit_bump_alloc(ctx, 8, ptr_local, "string");
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));
  ctx.ptr_to_f64(ptr_local);
}

fn emit_enum_contains_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, key_local: u32, number_key: bool, key_boxed: bool) {
  if number_key || key_boxed {
    let unboxed_key = if key_boxed {
      let idx = ctx.alloc_local();
      equality::emit_unbox_boxed_number_local(ctx, key_local);
      ctx.emit(Instruction::LocalSet(idx));
      idx
    } else {
      key_local
    };
    // The Enum contract checks the numeric range, including the tag slot.
    // Keep f64 comparisons: fractional indices are not truncated to integers.
    ctx.emit(Instruction::LocalGet(unboxed_key));
    ctx.emit(f64_const(0.0));
    ctx.emit(Instruction::F64Ge);
    ctx.emit(Instruction::LocalGet(unboxed_key));
    emit_enum_header_count_f64(ctx, receiver_local);
    ctx.emit(f64_const(1.0));
    ctx.emit(Instruction::F64Add);
    ctx.emit(Instruction::F64Lt);
    ctx.emit(Instruction::I32And);
    ctx.emit(Instruction::F64ConvertI32U);
  } else {
    // Native numeric comparison rejects non-Number keys. Their erased scalar
    // payloads must not be reinterpreted as indices (nil/false alias zero).
    ctx.emit(Instruction::Unreachable);
  }
}

fn emit_method_empty_value(ctx: &mut WasmGenCtx, receiver_local: u32, static_kind: Option<&'static str>) -> Result<(), String> {
  match static_kind {
    Some("list") => return emit_list_new(ctx, &[]),
    Some("map") => return emit_map_new(ctx, &[]),
    Some("set") => return emit_set_new(ctx, &[]),
    Some("string") => {
      emit_empty_string(ctx);
      return Ok(());
    }
    Some(_) => {
      ctx.emit(f64_const(0.0));
      return Ok(());
    }
    None => {}
  }

  let list_tag = get_type_tag(ctx, "list");
  let map_tag = get_type_tag(ctx, "map");
  let set_tag = get_type_tag(ctx, "set");
  let string_tag = get_type_tag(ctx, "string");
  let type_local = ctx.alloc_local();
  emit_type_of_local(ctx, receiver_local);
  ctx.emit(Instruction::LocalSet(type_local));

  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(list_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_list_new(ctx, &[])?;
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(map_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_map_new(ctx, &[])?;
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(set_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_set_new(ctx, &[])?;
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(string_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_empty_string(ctx);
  ctx.emit(Instruction::Else);
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  Ok(())
}

fn emit_method_empty_question(ctx: &mut WasmGenCtx, receiver_local: u32, static_kind: Option<&'static str>) -> Result<(), String> {
  match static_kind {
    Some("nil") => {
      ctx.emit(f64_const(1.0));
      return Ok(());
    }
    Some("string") => {
      ctx.emit(f64_const(1.0));
      ctx.emit(f64_const(0.0));
      emit_heap_count_from_local(ctx, receiver_local);
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::F64Eq);
      ctx.emit(Instruction::Select);
      return Ok(());
    }
    Some("enum") => {
      ctx.emit(Instruction::LocalGet(receiver_local));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::I32Load16U(mem_arg_i16(0)));
      ctx.emit(Instruction::I32Eqz);
      ctx.emit(Instruction::F64ConvertI32U);
      return Ok(());
    }
    Some("list" | "map" | "set" | "struct") => {
      ctx.emit(Instruction::LocalGet(receiver_local));
      ctx.emit(Instruction::I32TruncF64U);
      ctx.emit(Instruction::I32Load(mem_arg_i32(0)));
      ctx.emit(Instruction::I32Eqz);
      ctx.emit(Instruction::F64ConvertI32U);
      return Ok(());
    }
    Some(_) => {
      ctx.emit(f64_const(0.0));
      return Ok(());
    }
    None => {}
  }

  let nil_tag = get_type_tag(ctx, "nil");
  let list_tag = get_type_tag(ctx, "list");
  let map_tag = get_type_tag(ctx, "map");
  let set_tag = get_type_tag(ctx, "set");
  let string_tag = get_type_tag(ctx, "string");
  let enum_tag = get_type_tag(ctx, "enum");
  let struct_tag = get_type_tag(ctx, "struct");
  let type_local = ctx.alloc_local();
  emit_type_of_local(ctx, receiver_local);
  ctx.emit(Instruction::LocalSet(type_local));

  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(nil_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.emit(f64_const(1.0));
  ctx.emit(Instruction::Else);

  for (tag, is_enum, is_u32_header) in [
    (list_tag, false, true),
    (map_tag, false, true),
    (set_tag, false, true),
    (string_tag, false, false),
    (enum_tag, true, false),
    (struct_tag, false, true),
  ] {
    ctx.emit(Instruction::LocalGet(type_local));
    ctx.emit(f64_const(tag));
    ctx.emit(Instruction::F64Eq);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    ctx.emit(f64_const(1.0));
    ctx.emit(f64_const(0.0));
    if is_enum {
      emit_enum_header_count_f64(ctx, receiver_local);
    } else if is_u32_header {
      emit_struct_header_count_f64(ctx, receiver_local);
    } else {
      emit_heap_count_from_local(ctx, receiver_local);
    }
    ctx.emit(f64_const(0.0));
    ctx.emit(Instruction::F64Eq);
    ctx.emit(Instruction::Select);
    ctx.emit(Instruction::Else);
  }

  ctx.emit(f64_const(0.0));
  for _ in 0..6 {
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::End);
  Ok(())
}

fn emit_method_contains(
  ctx: &mut WasmGenCtx,
  receiver_local: u32,
  key_local: u32,
  key_desc: u32,
  number_key: bool,
  key_boxed: bool,
  static_kind: Option<&'static str>,
) -> Result<(), String> {
  match static_kind {
    Some("list") => {
      emit_list_contains_from_local(ctx, receiver_local, key_local, key_boxed);
      return Ok(());
    }
    Some("map") => {
      emit_map_contains_from_local(ctx, receiver_local, key_local, key_desc);
      return Ok(());
    }
    Some("set") => {
      emit_set_includes_from_local(ctx, receiver_local, key_local, key_desc);
      return Ok(());
    }
    Some("enum") => {
      emit_enum_contains_from_local(ctx, receiver_local, key_local, number_key, key_boxed);
      return Ok(());
    }
    Some(_) => {
      ctx.emit(f64_const(0.0));
      return Ok(());
    }
    None => {}
  }

  let list_tag = get_type_tag(ctx, "list");
  let map_tag = get_type_tag(ctx, "map");
  let set_tag = get_type_tag(ctx, "set");
  let enum_tag = get_type_tag(ctx, "enum");
  let type_local = ctx.alloc_local();
  emit_type_of_local(ctx, receiver_local);
  ctx.emit(Instruction::LocalSet(type_local));

  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(list_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_list_contains_from_local(ctx, receiver_local, key_local, key_boxed);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(map_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_map_contains_from_local(ctx, receiver_local, key_local, key_desc);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(set_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_set_includes_from_local(ctx, receiver_local, key_local, key_desc);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(enum_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_enum_contains_from_local(ctx, receiver_local, key_local, number_key, key_boxed);
  ctx.emit(Instruction::Else);
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  Ok(())
}

/// Push 1.0 when `update` should rewrite the slot named by `key_local`, else 0.0.
/// Mirrors the core `update` definition: List checks the index bounds, Map checks
/// key presence and Enum always rewrites its payload slot. Other receivers trap,
/// matching the native `raise`, because the scalar ABI cannot update them.
pub(super) fn emit_update_has_slot(ctx: &mut WasmGenCtx, receiver_local: u32, key_local: u32, key_desc: u32) {
  let list_tag = get_type_tag(ctx, "list");
  let map_tag = get_type_tag(ctx, "map");
  let enum_tag = get_type_tag(ctx, "enum");
  let type_local = ctx.alloc_local();
  emit_type_of_local(ctx, receiver_local);
  ctx.emit(Instruction::LocalSet(type_local));

  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(list_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_list_contains_from_local(ctx, receiver_local, key_local, false);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(map_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_map_contains_from_local(ctx, receiver_local, key_local, key_desc);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(enum_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_enum_slot_checked_from_local(ctx, receiver_local, key_local);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
}

/// Push 1.0 when `index_local` names an existing Enum slot (the tag at 0 or a
/// payload), and trap otherwise, matching the native `&enum:nth` range error.
/// Compact layout: `[count:u32 @ 0][tag_id:u32 @ 4][payload0:f64 @ 8]...`, so
/// valid indices are `0..=payload_count`.
fn emit_enum_slot_checked_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, index_local: u32) {
  let ptr_local = emit_ptr_local_from_receiver(ctx, receiver_local);
  let payload_count = super::emit_load_enum_count_i32(ctx, ptr_local);
  let slot_count = ctx.alloc_local_typed(ValType::I32);
  ctx.emit(Instruction::LocalGet(payload_count));
  ctx.emit(Instruction::I32Const(1));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalSet(slot_count));
  emit_list_index_in_bounds_from_locals(ctx, slot_count, index_local);
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.emit(Instruction::Unreachable);
  ctx.emit(Instruction::Else);
  ctx.emit(f64_const(1.0));
  ctx.emit(Instruction::End);
}

fn emit_method_includes(
  ctx: &mut WasmGenCtx,
  receiver_local: u32,
  target_local: u32,
  target_desc: u32,
  static_kind: Option<&'static str>,
) -> Result<(), String> {
  match static_kind {
    Some("list") => {
      emit_list_includes_from_local(ctx, receiver_local, target_local);
      return Ok(());
    }
    Some("map") => {
      emit_map_includes_from_local(ctx, receiver_local, target_local, target_desc);
      return Ok(());
    }
    Some("set") => {
      emit_set_includes_from_local(ctx, receiver_local, target_local, target_desc);
      return Ok(());
    }
    Some("string") => {
      emit_str_includes_from_local(ctx, receiver_local, target_local);
      return Ok(());
    }
    Some(_) => {
      ctx.emit(f64_const(0.0));
      return Ok(());
    }
    None => {}
  }

  let list_tag = get_type_tag(ctx, "list");
  let map_tag = get_type_tag(ctx, "map");
  let set_tag = get_type_tag(ctx, "set");
  let string_tag = get_type_tag(ctx, "string");
  let type_local = ctx.alloc_local();
  emit_type_of_local(ctx, receiver_local);
  ctx.emit(Instruction::LocalSet(type_local));

  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(list_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_list_includes_from_local(ctx, receiver_local, target_local);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(map_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_map_includes_from_local(ctx, receiver_local, target_local, target_desc);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(set_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_set_includes_from_local(ctx, receiver_local, target_local, target_desc);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(string_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_str_includes_from_local(ctx, receiver_local, target_local);
  ctx.emit(Instruction::Else);
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  Ok(())
}

/// `.includes? str needle` — string substring check via __rt_str_find_index >= 0.
fn emit_str_includes_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, target_local: u32) {
  use wasm_encoder::Ieee64;
  let recv_ptr = emit_ptr_local_from_receiver(ctx, receiver_local);
  let needle_ptr = emit_ptr_local_from_receiver(ctx, target_local);
  ctx.emit(Instruction::LocalGet(recv_ptr));
  ctx.emit(Instruction::LocalGet(needle_ptr));
  ctx.call_rt("__rt_str_find_index");
  ctx.emit(Instruction::F64Const(Ieee64::from(0.0f64)));
  ctx.emit(Instruction::F64Ge);
  ctx.emit(Instruction::F64ConvertI32U);
}

fn emit_method_extreme(
  ctx: &mut WasmGenCtx,
  receiver_local: u32,
  use_min: bool,
  static_kind: Option<&'static str>,
) -> Result<(), String> {
  match static_kind {
    Some("list" | "set") => return emit_sequence_extreme_option_from_local(ctx, receiver_local, use_min),
    Some(_) => return emit_option_enum(ctx, None),
    None => {}
  }

  let list_tag = get_type_tag(ctx, "list");
  let set_tag = get_type_tag(ctx, "set");
  let type_local = ctx.alloc_local();
  emit_type_of_local(ctx, receiver_local);
  ctx.emit(Instruction::LocalSet(type_local));

  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(list_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_sequence_extreme_option_from_local(ctx, receiver_local, use_min)?;
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(set_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_sequence_extreme_option_from_local(ctx, receiver_local, use_min)?;
  ctx.emit(Instruction::Else);
  emit_option_enum(ctx, None)?;
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  Ok(())
}

fn emit_map_assoc_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, key_local: u32, val_local: u32, key_desc: u32, val_desc: u32) {
  let fn_idx = *ctx
    .runtime_fn_index
    .get("__rt_map_assoc")
    .expect("runtime helper __rt_map_assoc must exist");
  let ptr_local = emit_ptr_local_from_receiver(ctx, receiver_local);
  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::LocalGet(key_local));
  ctx.emit(Instruction::LocalGet(val_local));
  ctx.emit(Instruction::I32Const(heap::pack_map_kv_header(key_desc, val_desc) as i32));
  ctx.emit(Instruction::Call(fn_idx));
  ctx.emit(Instruction::F64ConvertI32U);
}

fn emit_list_assoc_from_local(
  ctx: &mut WasmGenCtx,
  receiver_local: u32,
  index_local: u32,
  val_local: u32,
  val_desc: u32,
  key_boxed: bool,
) {
  let ptr_local = emit_ptr_local_from_receiver(ctx, receiver_local);
  let count_local = super::emit_load_container_count_i32(ctx, ptr_local);
  let src_desc = super::emit_load_container_kind_i32(ctx, ptr_local);
  let out_desc = super::emit_join_slot_kind_with_const_i32(ctx, src_desc, val_desc);
  let val_desc_local = ctx.alloc_i32(val_desc as i32);
  let boxed_val = ctx.alloc_local();
  ctx.emit(Instruction::LocalGet(val_local));
  ctx.emit(Instruction::LocalSet(boxed_val));
  heap::emit_maybe_box_elem_for_target_desc(ctx, boxed_val, val_desc_local, out_desc);
  let idx_local = ctx.alloc_local_typed(ValType::I32);
  if key_boxed {
    equality::emit_unbox_boxed_number_local(ctx, index_local);
  } else {
    ctx.emit(Instruction::LocalGet(index_local));
  }
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(idx_local));

  let dst = super::emit_alloc_typed_list_dyn(ctx, count_local, out_desc);

  let dst_base = super::emit_addr_offset(ctx, dst, 8);
  let src_base = super::emit_addr_offset(ctx, ptr_local, 8);
  heap::emit_copy_f64_or_box_elems(ctx, dst_base, src_base, count_local, src_desc, out_desc);

  ctx.emit(Instruction::LocalGet(dst));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(idx_local));
  ctx.emit(Instruction::I32Const(8));
  ctx.emit(Instruction::I32Mul);
  ctx.emit(Instruction::I32Add);
  ctx.emit(Instruction::LocalGet(boxed_val));
  ctx.emit(Instruction::F64Store(mem_arg_f64(0)));

  ctx.ptr_to_f64(dst);
}

fn emit_enum_assoc_from_local(ctx: &mut WasmGenCtx, receiver_local: u32, index_local: u32, val_local: u32, key_boxed: bool) {
  let ptr_local = emit_ptr_local_from_receiver(ctx, receiver_local);
  let idx_local = ctx.alloc_local_typed(ValType::I32);
  if key_boxed {
    equality::emit_unbox_boxed_number_local(ctx, index_local);
  } else {
    ctx.emit(Instruction::LocalGet(index_local));
  }
  ctx.emit(Instruction::I32TruncF64U);
  ctx.emit(Instruction::LocalSet(idx_local));

  ctx.emit(Instruction::LocalGet(ptr_local));
  ctx.emit(Instruction::LocalGet(idx_local));
  ctx.emit(Instruction::LocalGet(val_local));
  ctx.call_rt("__rt_enum_assoc");
  ctx.emit(Instruction::F64ConvertI32U);
}

pub(super) fn emit_method_assoc(ctx: &mut WasmGenCtx, receiver_local: u32, key_local: u32, val_local: u32) -> Result<(), String> {
  emit_method_assoc_with_kind(ctx, receiver_local, key_local, val_local, (0, 0), false, None)
}

fn emit_method_assoc_with_kind(
  ctx: &mut WasmGenCtx,
  receiver_local: u32,
  key_local: u32,
  val_local: u32,
  (key_desc, val_desc): (u32, u32),
  key_boxed: bool,
  static_kind: Option<&'static str>,
) -> Result<(), String> {
  match static_kind {
    Some("list") => {
      emit_list_assoc_from_local(ctx, receiver_local, key_local, val_local, val_desc, key_boxed);
      return Ok(());
    }
    Some("map") => {
      emit_map_assoc_from_local(ctx, receiver_local, key_local, val_local, key_desc, val_desc);
      return Ok(());
    }
    Some("enum") => {
      emit_enum_assoc_from_local(ctx, receiver_local, key_local, val_local, key_boxed);
      return Ok(());
    }
    Some(_) => {
      ctx.emit(f64_const(0.0));
      return Ok(());
    }
    None => {}
  }

  let list_tag = super::get_type_tag(ctx, "list");
  let map_tag = super::get_type_tag(ctx, "map");
  let type_name = super::get_type_tag(ctx, "enum");
  let type_local = ctx.alloc_local();
  emit_type_of_local(ctx, receiver_local);
  ctx.emit(Instruction::LocalSet(type_local));

  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(list_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_list_assoc_from_local(ctx, receiver_local, key_local, val_local, val_desc, key_boxed);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(map_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_map_assoc_from_local(ctx, receiver_local, key_local, val_local, key_desc, val_desc);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(type_name));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_enum_assoc_from_local(ctx, receiver_local, key_local, val_local, key_boxed);
  ctx.emit(Instruction::Else);
  // Unhandled (struct not implemented yet in dynamic dispatch)
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  Ok(())
}

fn emit_method_count(ctx: &mut WasmGenCtx, receiver_local: u32, static_kind: Option<&'static str>) -> Result<(), String> {
  match static_kind {
    Some("nil") => {
      ctx.emit(f64_const(0.0));
      return Ok(());
    }
    Some("string") => {
      emit_heap_count_from_local(ctx, receiver_local);
      return Ok(());
    }
    Some("enum") => {
      emit_enum_header_count_f64(ctx, receiver_local);
      return Ok(());
    }
    Some("list" | "map" | "set" | "struct") => {
      emit_struct_header_count_f64(ctx, receiver_local);
      return Ok(());
    }
    Some(_) => {
      ctx.emit(f64_const(0.0));
      return Ok(());
    }
    None => {}
  }

  let nil_tag = get_type_tag(ctx, "nil");
  let list_tag = get_type_tag(ctx, "list");
  let map_tag = get_type_tag(ctx, "map");
  let set_tag = get_type_tag(ctx, "set");
  let string_tag = get_type_tag(ctx, "string");
  let enum_tag = get_type_tag(ctx, "enum");
  let struct_tag = get_type_tag(ctx, "struct");
  let type_local = ctx.alloc_local();
  emit_type_of_local(ctx, receiver_local);
  ctx.emit(Instruction::LocalSet(type_local));

  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(nil_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::Else);

  for (tag, is_enum, is_u32_header) in [
    (list_tag, false, true),
    (map_tag, false, true),
    (set_tag, false, true),
    (string_tag, false, false),
    (enum_tag, true, false),
    (struct_tag, false, true),
  ] {
    ctx.emit(Instruction::LocalGet(type_local));
    ctx.emit(f64_const(tag));
    ctx.emit(Instruction::F64Eq);
    ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
    if is_enum {
      emit_enum_header_count_f64(ctx, receiver_local);
    } else if is_u32_header {
      emit_struct_header_count_f64(ctx, receiver_local);
    } else {
      emit_heap_count_from_local(ctx, receiver_local);
    }
    ctx.emit(Instruction::Else);
  }

  ctx.emit(f64_const(0.0));
  for _ in 0..6 {
    ctx.emit(Instruction::End);
  }
  ctx.emit(Instruction::End);
  Ok(())
}

fn emit_method_nth(
  ctx: &mut WasmGenCtx,
  receiver_local: u32,
  index_local: u32,
  box_read: bool,
  static_kind: Option<&'static str>,
) -> Result<(), String> {
  match static_kind {
    Some("list") => {
      emit_list_nth_from_local(ctx, receiver_local, index_local, box_read);
      return Ok(());
    }
    Some("enum") => {
      emit_enum_nth_from_local(ctx, receiver_local, index_local);
      return Ok(());
    }
    Some("string") => {
      emit_str_nth_from_local(ctx, receiver_local, index_local);
      return Ok(());
    }
    Some(_) => {
      ctx.emit(f64_const(0.0));
      return Ok(());
    }
    None => {}
  }

  let list_tag = get_type_tag(ctx, "list");
  let type_name = get_type_tag(ctx, "enum");
  let string_tag = get_type_tag(ctx, "string");
  let type_local = ctx.alloc_local();
  emit_type_of_local(ctx, receiver_local);
  ctx.emit(Instruction::LocalSet(type_local));

  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(list_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_list_nth_from_local(ctx, receiver_local, index_local, box_read);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(type_name));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_enum_nth_from_local(ctx, receiver_local, index_local);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(string_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_str_nth_from_local(ctx, receiver_local, index_local);
  ctx.emit(Instruction::Else);
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  Ok(())
}

fn emit_method_first(
  ctx: &mut WasmGenCtx,
  receiver_local: u32,
  box_read: bool,
  static_kind: Option<&'static str>,
) -> Result<(), String> {
  match static_kind {
    Some("list") => {
      emit_list_first_from_local(ctx, receiver_local, box_read);
      return Ok(());
    }
    Some("enum") => {
      let zero = ctx.alloc_local();
      ctx.emit(f64_const(0.0));
      ctx.emit(Instruction::LocalSet(zero));
      emit_enum_nth_from_local(ctx, receiver_local, zero);
      return Ok(());
    }
    Some("string") => {
      emit_str_first_from_local(ctx, receiver_local);
      return Ok(());
    }
    Some(_) => {
      ctx.emit(f64_const(0.0));
      return Ok(());
    }
    None => {}
  }

  let list_tag = get_type_tag(ctx, "list");
  let type_name = get_type_tag(ctx, "enum");
  let string_tag = get_type_tag(ctx, "string");
  let type_local = ctx.alloc_local();
  emit_type_of_local(ctx, receiver_local);
  ctx.emit(Instruction::LocalSet(type_local));

  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(list_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_list_first_from_local(ctx, receiver_local, box_read);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(type_name));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  let zero = ctx.alloc_local();
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::LocalSet(zero));
  emit_enum_nth_from_local(ctx, receiver_local, zero);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(string_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_str_first_from_local(ctx, receiver_local);
  ctx.emit(Instruction::Else);
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  Ok(())
}

fn emit_method_rest(ctx: &mut WasmGenCtx, receiver_local: u32, static_kind: Option<&'static str>) -> Result<(), String> {
  match static_kind {
    Some("list") => {
      emit_list_rest_from_local(ctx, receiver_local);
      return Ok(());
    }
    Some("string") => {
      let ptr = emit_ptr_local_from_receiver(ctx, receiver_local);
      emit_str_rest_from_ptr(ctx, ptr);
      return Ok(());
    }
    Some(_) => {
      ctx.emit(f64_const(0.0));
      return Ok(());
    }
    None => {}
  }

  let list_tag = get_type_tag(ctx, "list");
  let string_tag = get_type_tag(ctx, "string");
  let type_local = ctx.alloc_local();
  emit_type_of_local(ctx, receiver_local);
  ctx.emit(Instruction::LocalSet(type_local));

  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(list_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_list_rest_from_local(ctx, receiver_local);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(string_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  let ptr = emit_ptr_local_from_receiver(ctx, receiver_local);
  emit_str_rest_from_ptr(ctx, ptr);
  ctx.emit(Instruction::Else);
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  Ok(())
}

pub(super) fn emit_method_get(ctx: &mut WasmGenCtx, receiver_local: u32, key_local: u32, key_desc: u32) -> Result<(), String> {
  emit_method_get_with_kind(ctx, receiver_local, key_local, key_desc, false, None)
}

fn emit_method_get_with_kind(
  ctx: &mut WasmGenCtx,
  receiver_local: u32,
  key_local: u32,
  key_desc: u32,
  box_read: bool,
  static_kind: Option<&'static str>,
) -> Result<(), String> {
  match static_kind {
    Some("map") => {
      emit_map_get_from_local(ctx, receiver_local, key_local, key_desc, box_read);
      return Ok(());
    }
    Some("list") => {
      emit_list_nth_from_local(ctx, receiver_local, key_local, box_read);
      return Ok(());
    }
    Some("enum") => {
      emit_enum_nth_from_local(ctx, receiver_local, key_local);
      return Ok(());
    }
    Some(_) => {
      ctx.emit(f64_const(0.0));
      return Ok(());
    }
    None => {}
  }

  let map_tag = get_type_tag(ctx, "map");
  let list_tag = get_type_tag(ctx, "list");
  let type_name = get_type_tag(ctx, "enum");
  let type_local = ctx.alloc_local();
  emit_type_of_local(ctx, receiver_local);
  ctx.emit(Instruction::LocalSet(type_local));

  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(map_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_map_get_from_local(ctx, receiver_local, key_local, key_desc, box_read);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(list_tag));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_list_nth_from_local(ctx, receiver_local, key_local, box_read);
  ctx.emit(Instruction::Else);
  ctx.emit(Instruction::LocalGet(type_local));
  ctx.emit(f64_const(type_name));
  ctx.emit(Instruction::F64Eq);
  ctx.emit(Instruction::If(wasm_encoder::BlockType::Result(ValType::F64)));
  emit_enum_nth_from_local(ctx, receiver_local, key_local);
  ctx.emit(Instruction::Else);
  ctx.emit(f64_const(0.0));
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  ctx.emit(Instruction::End);
  Ok(())
}

/// Emit argument evaluation for a direct function call.
///
/// Handles three cases:
/// - Fixed-arity (no rest): evaluates each arg, pads nil for missing optional args.
/// - Rest args (callee has `&`): evaluates the first `fixed` args as-is, then
///   packs the remaining args into a list and passes that as the last f64 param.
pub(super) fn emit_call_args(
  ctx: &mut WasmGenCtx,
  args_list: &[Calcit],
  target_arity: u32,
  rest_fixed: Option<u32>,
) -> Result<(), String> {
  match rest_fixed {
    Some(fixed) => {
      let fixed = fixed as usize;
      if args_list.len() < fixed {
        return Err(format!("rest-args call expected at least {} args, got {}", fixed, args_list.len()));
      }
      // Emit fixed args directly
      for arg in args_list.iter().take(fixed) {
        emit_expr(ctx, arg)?;
      }
      // Pack the rest into a list
      emit_list_new(ctx, &args_list[fixed..])?;
    }
    None => {
      for arg in args_list {
        emit_expr(ctx, arg)?;
      }
      // Pad nil for missing optional args
      for _ in args_list.len()..(target_arity as usize) {
        ctx.emit(f64_const(0.0));
      }
    }
  }
  Ok(())
}
