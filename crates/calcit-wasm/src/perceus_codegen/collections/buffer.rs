//! `Buffer` and `BufList` lowering helpers for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn emit_format_buf_list_to_str(&mut self, buf_list_local: u32) -> Result<u32, PerceusCodegenError> {
    let len_loc = self.alloc_local(ValType::I32);
    let out = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(buf_list_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_loc));
    self.emit_rc_drop(buf_list_local);
    let (p_addr, p_len) = self.registry.lookup_string(b"(&buf-list count=");
    self.emit(Instruction::I32Const(p_addr));
    self.emit(Instruction::I32Const(p_len));
    self.emit(Instruction::Call(FN_STR_FROM_RODATA));
    self.emit(Instruction::LocalGet(len_loc));
    self.emit(Instruction::F64ConvertI32U);
    self.emit(Instruction::Call(FN_F64_TO_STR));
    self.emit(Instruction::Call(FN_STR_CONCAT));
    let (s_addr, s_len) = self.registry.lookup_string(b")");
    self.emit(Instruction::I32Const(s_addr));
    self.emit(Instruction::I32Const(s_len));
    self.emit(Instruction::Call(FN_STR_FROM_RODATA));
    self.emit(Instruction::Call(FN_STR_CONCAT));
    self.emit(Instruction::LocalSet(out));
    Ok(out)
  }

  pub(in crate::perceus_codegen) fn emit_format_buffer_to_str(&mut self, buf_local: u32) -> Result<u32, PerceusCodegenError> {
    let len_loc = self.alloc_local(ValType::I32);
    let out = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(buf_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(len_loc));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit_rc_drop(buf_local);
      let (addr, len) = self.registry.lookup_string(b"(&buffer)");
      self.emit(Instruction::I32Const(addr));
      self.emit(Instruction::I32Const(len));
      self.emit(Instruction::Call(FN_STR_FROM_RODATA));
    }
    self.emit(Instruction::Else);
    {
      let shown = self.alloc_local(ValType::I32);
      let d_cnt = self.alloc_local(ValType::I32);
      let rem = self.alloc_local(ValType::I32);
      let total_len = self.alloc_local(ValType::I32);
      let i_loc = self.alloc_local(ValType::I32);
      let byte_val = self.alloc_local(ValType::I32);
      let nib = self.alloc_local(ValType::I32);
      let dst_pos = self.alloc_local(ValType::I32);

      self.emit(Instruction::LocalGet(len_loc));
      self.emit(Instruction::I32Const(8));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::I32Const(8));
        self.emit(Instruction::LocalSet(shown));
        self.emit(Instruction::LocalGet(len_loc));
        self.emit(Instruction::I32Const(8));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalTee(rem));
        self.emit(Instruction::LocalSet(byte_val));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(d_cnt));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit_inc_i32(d_cnt);
          self.emit(Instruction::LocalGet(byte_val));
          self.emit(Instruction::I32Const(10));
          self.emit(Instruction::I32DivU);
          self.emit(Instruction::LocalTee(byte_val));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32GtU);
          self.emit(Instruction::BrIf(0));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
        // "(&buffer" (8) + 8*3 (24) + " ..+" (4) + d_cnt + ")" (1) = 37 + d_cnt
        self.emit(Instruction::I32Const(37));
        self.emit(Instruction::LocalGet(d_cnt));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(total_len));
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(len_loc));
        self.emit(Instruction::LocalSet(shown));
        // "(&buffer" (8) + 3 * len + ")" (1) = 9 + 3 * len
        self.emit(Instruction::LocalGet(len_loc));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Mul);
        self.emit(Instruction::I32Const(9));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(total_len));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let dst = self.emit_alloc_bytes_of_len(total_len, DESC_STRING);
      // "(&bu" = 0x75622628, "ffer" = 0x72656666 at dst + 12..20
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(0x7562_2628));
      self.emit(Instruction::I32Store(mem_i32(12)));
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(0x7265_6666));
      self.emit(Instruction::I32Store(mem_i32(16)));

      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_loc));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_loc));
        self.emit(Instruction::LocalGet(shown));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(buf_local));
        self.emit(Instruction::LocalGet(i_loc));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
        self.emit(Instruction::LocalSet(byte_val));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(i_loc));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Mul);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalTee(dst_pos));
        self.emit(Instruction::I32Const(b' ' as i32));
        self.emit(Instruction::I32Store8(mem_u8(20)));

        // High nibble
        self.emit(Instruction::LocalGet(dst_pos));
        self.emit(Instruction::LocalGet(byte_val));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32ShrU);
        self.emit(Instruction::LocalTee(nib));
        self.emit(Instruction::I32Const(48));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(nib));
        self.emit(Instruction::I32Const(87));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(nib));
        self.emit(Instruction::I32Const(10));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::Select);
        self.emit(Instruction::I32Store8(mem_u8(21)));

        // Low nibble
        self.emit(Instruction::LocalGet(dst_pos));
        self.emit(Instruction::LocalGet(byte_val));
        self.emit(Instruction::I32Const(15));
        self.emit(Instruction::I32And);
        self.emit(Instruction::LocalTee(nib));
        self.emit(Instruction::I32Const(48));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(nib));
        self.emit(Instruction::I32Const(87));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(nib));
        self.emit(Instruction::I32Const(10));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::Select);
        self.emit(Instruction::I32Store8(mem_u8(22)));

        self.emit_inc_i32(i_loc);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(len_loc));
      self.emit(Instruction::I32Const(8));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        // " ..+" = 0x2b2e2e20 at dst + 44 (12 + 32)
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::I32Const(0x2b2e_2e20));
        self.emit(Instruction::I32Store(mem_i32(44)));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(d_cnt));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(dst_pos));
        self.emit(Instruction::LocalGet(rem));
        self.emit(Instruction::LocalSet(byte_val));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(dst_pos));
          self.emit(Instruction::LocalGet(byte_val));
          self.emit(Instruction::I32Const(10));
          self.emit(Instruction::I32RemU);
          self.emit(Instruction::I32Const(48));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Store8(mem_u8(48)));
          self.emit(Instruction::LocalGet(dst_pos));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(dst_pos));
          self.emit(Instruction::LocalGet(byte_val));
          self.emit(Instruction::I32Const(10));
          self.emit(Instruction::I32DivU);
          self.emit(Instruction::LocalTee(byte_val));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32GtU);
          self.emit(Instruction::BrIf(0));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(total_len));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Const(b')' as i32));
      self.emit(Instruction::I32Store8(mem_u8(11)));

      self.emit_rc_drop(buf_local);
      self.emit(Instruction::LocalGet(dst));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    self.emit(Instruction::LocalSet(out));
    Ok(out)
  }

  pub(in crate::perceus_codegen) fn emit_buf_list_new(&mut self, expr_ty: &CalcitTypeAnnotation) -> Result<(), PerceusCodegenError> {
    let desc_id = if let CalcitTypeAnnotation::BufList(elem_ty) = expr_ty
      && classify_ownership(elem_ty.as_ref()).is_heap_managed()
      && wasm_val_type(elem_ty.as_ref()) == ValType::I32
    {
      DESC_LIST_HEAP
    } else {
      DESC_LIST_SCALAR
    };
    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let inner = self.emit_alloc_list_of_len(zero, desc_id);

    let kind_and_size = (MIN_ALLOC_BYTES << 16) | (DESC_BUF_LIST & 0xFFFF);
    let buf = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(MIN_ALLOC_BYTES));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(buf));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));
    self.emit(Instruction::LocalGet(buf));
    self.emit(Instruction::LocalGet(inner));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(buf));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_buf_list_push(
    &mut self,
    buf_expr: &PerceusExpr,
    item_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let buf_eff = self.effective_type(buf_expr);
    let item_eff = self.effective_type(item_expr);
    let elem_ty = match buf_eff.as_ref() {
      CalcitTypeAnnotation::BufList(elem) if !matches!(elem.as_ref(), CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic) => {
        elem.clone()
      }
      _ => item_eff,
    };
    let item_vt = wasm_val_type(elem_ty.as_ref());
    let item_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && item_vt == ValType::I32;
    let desc_id = if item_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(buf_expr)?;
    let buf = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(buf));
    self.emit_expr(item_expr)?;
    let item = self.alloc_local(item_vt);
    self.emit(Instruction::LocalSet(item));

    let inner = self.alloc_local(ValType::I32);
    let old_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(buf));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(inner));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(old_len));

    self.emit(Instruction::LocalGet(inner));
    self.emit(Instruction::I32Const(desc_id));
    self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
    self.emit(Instruction::LocalSet(inner));

    self.emit_slot_addr(inner, old_len, 3);
    self.emit(Instruction::LocalGet(item));
    self.emit_store_slot(16, item_vt);

    self.emit(Instruction::LocalGet(inner));
    self.emit(Instruction::LocalGet(old_len));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(buf));
    self.emit(Instruction::LocalGet(inner));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(buf));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_buf_list_concat(
    &mut self,
    buf_expr: &PerceusExpr,
    list_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let buf_eff = self.effective_type(buf_expr);
    let rhs_eff = self.effective_type(list_expr);
    let elem_ty = match buf_eff.as_ref() {
      CalcitTypeAnnotation::BufList(elem) if !matches!(elem.as_ref(), CalcitTypeAnnotation::Never | CalcitTypeAnnotation::Dynamic) => {
        elem.clone()
      }
      _ => extract_list_elem_type(rhs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never)),
    };
    let elem_vt = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_vt == ValType::I32;
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(buf_expr)?;
    let buf = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(buf));
    self.emit_expr(list_expr)?;
    let rhs = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(rhs));

    let rhs_len = self.emit_load_collection_len(rhs);

    let inner = self.emit_load_collection_len(buf);

    let i_tmp = self.alloc_local(ValType::I32);
    let item = self.alloc_local(elem_vt);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(rhs_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit_slot_addr(rhs, i_tmp, 3);
      self.emit_load_slot(16, elem_vt);
      self.emit(Instruction::LocalSet(item));
      if elem_is_heap {
        self.emit_rc_dup(item);
      }

      let old_len = self.emit_load_collection_len(inner);

      self.emit(Instruction::LocalGet(inner));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
      self.emit(Instruction::LocalSet(inner));

      self.emit_slot_addr(inner, old_len, 3);
      self.emit(Instruction::LocalGet(item));
      self.emit_store_slot(16, elem_vt);

      self.emit(Instruction::LocalGet(inner));
      self.emit(Instruction::LocalGet(old_len));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(buf));
    self.emit(Instruction::LocalGet(inner));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit_rc_drop(rhs);
    self.emit(Instruction::LocalGet(buf));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_buf_list_count(&mut self, buf_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    if let Some(buf_idx) = self.try_borrow_dup_local(buf_expr, &[]) {
      self.emit(Instruction::LocalGet(buf_idx));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::F64ConvertI32U);
      return Ok(());
    }
    self.emit_expr(buf_expr)?;
    let buf = self.alloc_local(ValType::I32);
    let len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(buf));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len));

    if !buf_expr.borrowed {
      self.emit_rc_drop(buf);
    }
    self.emit(Instruction::LocalGet(len));
    self.emit(Instruction::F64ConvertI32U);
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_buf_list_to_list(&mut self, buf_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(buf_expr)?;
    let buf = self.alloc_local(ValType::I32);
    let inner = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(buf));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(inner));
    self.emit(Instruction::Call(FN_RC_DUP));

    self.emit_rc_drop(buf);
    self.emit(Instruction::LocalGet(inner));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_buffer_new(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    let mut bytes_locals = Vec::with_capacity(args.len());
    for arg in args {
      if let PerceusExprKind::Literal(TypedLiteral::Str(hex)) = &arg.kind {
        let b = self.alloc_local(ValType::I32);
        if hex.len() == 2
          && hex.bytes().all(|ch| ch.is_ascii_hexdigit())
          && let Ok(byte) = u8::from_str_radix(hex.as_ref(), 16)
        {
          self.emit(Instruction::I32Const(i32::from(byte)));
          self.emit(Instruction::LocalSet(b));
        } else {
          self.emit(Instruction::Unreachable);
        }
        bytes_locals.push(b);
        continue;
      }
      let arg_ty = self.effective_type(arg);
      if matches!(arg_ty.as_ref(), CalcitTypeAnnotation::String) {
        self.emit_expr(arg)?;
        let s_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(s_ptr));
        // Validate 2-hex-digit string at runtime
        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Empty));
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);

        let b = self.alloc_local(ValType::I32);
        let nib = self.alloc_local(ValType::I32);
        let ch = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(b));
        for byte_off in [12u64, 13u64] {
          self.emit(Instruction::LocalGet(s_ptr));
          self.emit(Instruction::I32Load8U(mem_u8(byte_off)));
          self.emit(Instruction::LocalTee(ch));
          self.emit(Instruction::I32Const(b'0' as i32));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::LocalGet(ch));
          self.emit(Instruction::I32Const(b'9' as i32));
          self.emit(Instruction::I32LeU);
          self.emit(Instruction::I32And);
          self.emit(Instruction::If(BlockType::Empty));
          self.emit(Instruction::LocalGet(ch));
          self.emit(Instruction::I32Const(b'0' as i32));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(nib));
          self.emit(Instruction::Else);
          self.emit(Instruction::LocalGet(ch));
          self.emit(Instruction::I32Const(0x20));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalTee(ch));
          self.emit(Instruction::I32Const(b'a' as i32));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::LocalGet(ch));
          self.emit(Instruction::I32Const(b'f' as i32));
          self.emit(Instruction::I32LeU);
          self.emit(Instruction::I32And);
          self.emit(Instruction::If(BlockType::Empty));
          self.emit(Instruction::LocalGet(ch));
          self.emit(Instruction::I32Const(b'a' as i32 - 10));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(nib));
          self.emit(Instruction::Else);
          self.emit(Instruction::Unreachable);
          self.emit(Instruction::End);
          self.emit(Instruction::End);

          self.emit(Instruction::LocalGet(b));
          self.emit(Instruction::I32Const(4));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::LocalGet(nib));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalSet(b));
        }
        if effective_ownership(arg.ownership, arg_ty.as_ref()).is_heap_managed() {
          self.emit_rc_drop(s_ptr);
        }
        bytes_locals.push(b);
        continue;
      }

      if !matches!(arg_ty.as_ref(), CalcitTypeAnnotation::Number) {
        return Err(PerceusCodegenError::new(
          self.owner,
          format!(
            "`&buffer` in WASM requires each operand to have concrete `Number` or `String` type (narrow `BufferByte` with `match`), got `{}`",
            arg_ty.to_brief_string()
          ),
        ));
      }

      self.emit_expr(arg)?;
      let f = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalTee(f));
      self.emit(Instruction::LocalGet(f));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Ne);
      self.emit(Instruction::LocalGet(f));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32Or);
      self.emit(Instruction::LocalGet(f));
      self.emit(Instruction::F64Const(Ieee64::from(255.0)));
      self.emit(Instruction::F64Gt);
      self.emit(Instruction::I32Or);
      self.emit_trap_if();

      let b = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(f));
      self.emit(Instruction::I32TruncSatF64U);
      self.emit(Instruction::LocalSet(b));
      bytes_locals.push(b);
    }

    let len_local = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(bytes_locals.len() as i32));
    self.emit(Instruction::LocalSet(len_local));
    let ptr = self.emit_alloc_bytes_of_len(len_local, DESC_BUFFER);
    for (i, b) in bytes_locals.into_iter().enumerate() {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(b));
      self.emit(Instruction::I32Store8(mem_u8(12 + i as u64)));
    }
    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_buffer_to_utf8(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    buffer: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let ok = layout
      .resolve_variant_index(&EdnTag::new("ok"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "UTF-8 Result layout missing `:ok`"))?;
    let err = layout
      .resolve_variant_index(&EdnTag::new("err"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "UTF-8 Result layout missing `:err`"))?;
    let size = layout.total_bytes;
    let header = layout.kind_and_size;
    let validate = self
      .component
      .fn_utf8_valid
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "missing UTF-8 validator"))?;

    let src = self.alloc_local(ValType::I32);
    let bytes = self.alloc_local(ValType::I32);
    let len = self.alloc_local(ValType::I32);
    let variant = self.alloc_local(ValType::I32);
    let payload = self.alloc_local(ValType::I32);
    let result = self.alloc_local(ValType::I32);

    self.emit_expr(buffer)?;
    self.emit(Instruction::LocalTee(src));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len));
    self.emit(Instruction::LocalGet(src));
    self.emit(Instruction::I32Const(12));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalTee(bytes));
    self.emit(Instruction::LocalGet(len));
    self.emit_raw(Instruction::Call(validate));
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.emit(Instruction::I32Const(ok as i32));
    self.emit(Instruction::LocalSet(variant));
    self.emit(Instruction::LocalGet(bytes));
    self.emit(Instruction::LocalGet(len));
    self.emit(Instruction::Call(FN_STR_FROM_RODATA));
    self.emit(Instruction::Else);
    self.emit(Instruction::I32Const(err as i32));
    self.emit(Instruction::LocalSet(variant));
    let (addr, len) = self.registry.lookup_string(BUFFER_UTF8_ERROR);
    self.emit(Instruction::I32Const(addr));
    self.emit(Instruction::I32Const(len));
    self.emit(Instruction::Call(FN_STR_FROM_RODATA));
    self.emit(Instruction::End);
    self.emit(Instruction::LocalSet(payload));
    self.emit_rc_drop(src);

    self.emit(Instruction::I32Const(size));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(result));
    self.emit(Instruction::I32Const(header));
    self.emit(Instruction::I32Store(mem_i32(4)));
    self.emit(Instruction::LocalGet(result));
    self.emit(Instruction::LocalGet(variant));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(result));
    self.emit(Instruction::LocalGet(payload));
    self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));
    self.emit(Instruction::LocalGet(result));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_buffer_recode(
    &mut self,
    src_expr: &PerceusExpr,
    target_desc: i32,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(src_expr)?;
    let src = self.alloc_local(ValType::I32);
    let len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(src));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len));

    let dst = self.emit_alloc_bytes_of_len(len, target_desc);
    let i_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::I32Store8(mem_u8(12)));

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(src);
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_buffer_from_bytes(&mut self, list_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(list_expr)?;
    let src = self.alloc_local(ValType::I32);
    let len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(src));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len));

    let dst = self.emit_alloc_bytes_of_len(len, DESC_BUFFER);
    let i_tmp = self.alloc_local(ValType::I32);
    let f_tmp = self.alloc_local(ValType::F64);
    let trunc_tmp = self.alloc_local(ValType::F64);
    let byte_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::F64Load(mem_f64(16)));
      self.emit(Instruction::LocalSet(f_tmp));

      // Match `&buffer` numeric byte conversion: half-away-from-zero rounding, saturate to 0..=255, NaN -> 0.
      self.emit(Instruction::LocalGet(f_tmp));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Gt);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      {
        self.emit(Instruction::LocalGet(f_tmp));
        self.emit(Instruction::F64Const(Ieee64::from(255.0)));
        self.emit(Instruction::F64Ge);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        {
          self.emit(Instruction::I32Const(255));
        }
        self.emit(Instruction::Else);
        {
          self.emit(Instruction::LocalGet(f_tmp));
          self.emit(Instruction::F64Trunc);
          self.emit(Instruction::LocalTee(trunc_tmp));
          self.emit(Instruction::I32TruncSatF64U);
          self.emit(Instruction::LocalGet(f_tmp));
          self.emit(Instruction::LocalGet(trunc_tmp));
          self.emit(Instruction::F64Sub);
          self.emit(Instruction::F64Const(Ieee64::from(0.5)));
          self.emit(Instruction::F64Ge);
          self.emit(Instruction::I32Add);
        }
        self.emit(Instruction::End);
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::I32Const(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::LocalSet(byte_tmp));

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(byte_tmp));
      self.emit(Instruction::I32Store8(mem_u8(12)));

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    if !list_expr.borrowed {
      self.emit_rc_drop(src);
    }
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_buffer_to_bytes(&mut self, buf_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(buf_expr)?;
    let src = self.alloc_local(ValType::I32);
    let len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(src));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len));

    let dst = self.emit_alloc_list_of_len(len, DESC_LIST_SCALAR);
    let i_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);

      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::F64Store(mem_f64(16)));

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    if !buf_expr.borrowed {
      self.emit_rc_drop(src);
    }
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_buffer_get(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    buf_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let fallback_opt = CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    );
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some` variant"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none` variant"))?;

    let (buf_tmp, needs_coll_drop) = if let Some(borrowed_idx) = self.try_borrow_dup_local(buf_expr, &[idx_expr]) {
      (borrowed_idx, false)
    } else {
      self.emit_expr(buf_expr)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      (tmp, !buf_expr.borrowed)
    };

    let native_idx = self.try_emit_native_int_index(idx_expr)?;
    let idx_f64 = if native_idx.is_none() {
      self.emit_expr(idx_expr)?;
      let tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    } else {
      None
    };

    let len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(buf_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len));

    if let Some(idx_i64) = native_idx {
      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::LocalGet(len));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64LtU);
    } else {
      let idx_f = idx_f64.expect("f64 index local");
      // Valid index iff idx_f == trunc(idx_f) && idx_f >= 0.0 && idx_f < (len as f64).
      // NaN fails all comparisons; +Inf fails `< len as f64`; -Inf fails `>= 0.0`.
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Ge);
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::LocalGet(len));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32And);
    }

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let byte_f = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalGet(buf_tmp));
      if let Some(idx_i64) = native_idx {
        self.emit(Instruction::LocalGet(idx_i64));
        self.emit(Instruction::I32WrapI64);
      } else {
        self.emit(Instruction::LocalGet(idx_f64.expect("f64 index local")));
        self.emit(Instruction::I32TruncSatF64U);
      }
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::LocalSet(byte_f));

      if needs_coll_drop {
        self.emit_rc_drop(buf_tmp);
      }

      let opt_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(opt_ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::LocalGet(byte_f));
      self.emit(Instruction::F64Store(mem_f64(EnumLayout::payload_offset(0))));

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      if needs_coll_drop {
        self.emit_rc_drop(buf_tmp);
      }

      let opt_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(opt_ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  /// Zero-allocation fused `Buffer` byte read with default value (`.get-or` / `.unwrap-or (.get buf i) def`).
  pub(in crate::perceus_codegen) fn emit_buffer_get_or(
    &mut self,
    buf_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
    default_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let (buf_tmp, needs_coll_drop) = if let Some(borrowed_idx) = self.try_borrow_dup_local(buf_expr, &[idx_expr, default_expr]) {
      (borrowed_idx, false)
    } else {
      self.emit_expr(buf_expr)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      (tmp, !buf_expr.borrowed)
    };

    let native_idx = self.try_emit_native_int_index(idx_expr)?;
    let idx_f64 = if native_idx.is_none() {
      self.emit_expr(idx_expr)?;
      let tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    } else {
      None
    };

    self.emit_expr(default_expr)?;
    let def_f = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(def_f));

    let len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(buf_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len));

    if let Some(idx_i64) = native_idx {
      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::LocalGet(len));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64LtU);
    } else {
      let idx_f = idx_f64.expect("f64 index local");
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Ge);
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::LocalGet(len));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32And);
    }

    self.emit(Instruction::If(BlockType::Result(ValType::F64)));
    self.block_depth += 1;
    {
      let byte_f = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalGet(buf_tmp));
      if let Some(idx_i64) = native_idx {
        self.emit(Instruction::LocalGet(idx_i64));
        self.emit(Instruction::I32WrapI64);
      } else {
        self.emit(Instruction::LocalGet(idx_f64.expect("f64 index local")));
        self.emit(Instruction::I32TruncSatF64U);
      }
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::LocalSet(byte_f));

      if needs_coll_drop {
        self.emit_rc_drop(buf_tmp);
      }
      self.emit(Instruction::LocalGet(byte_f));
    }
    self.emit(Instruction::Else);
    {
      if needs_coll_drop {
        self.emit_rc_drop(buf_tmp);
      }
      self.emit(Instruction::LocalGet(def_f));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  /// Zero-allocation fused `Buffer` byte read with unwrap (`.unwrap (.get buf i)`).
  pub(in crate::perceus_codegen) fn emit_buffer_get_unwrap(
    &mut self,
    buf_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let (buf_tmp, needs_coll_drop) = if let Some(borrowed_idx) = self.try_borrow_dup_local(buf_expr, &[idx_expr]) {
      (borrowed_idx, false)
    } else {
      self.emit_expr(buf_expr)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      (tmp, !buf_expr.borrowed)
    };

    let native_idx = self.try_emit_native_int_index(idx_expr)?;
    let idx_f64 = if native_idx.is_none() {
      self.emit_expr(idx_expr)?;
      let tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    } else {
      None
    };

    let len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(buf_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len));

    if let Some(idx_i64) = native_idx {
      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::LocalGet(len));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64LtU);
    } else {
      let idx_f = idx_f64.expect("f64 index local");
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Ge);
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::LocalGet(len));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32And);
    }

    self.emit(Instruction::If(BlockType::Result(ValType::F64)));
    self.block_depth += 1;
    {
      let byte_f = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalGet(buf_tmp));
      if let Some(idx_i64) = native_idx {
        self.emit(Instruction::LocalGet(idx_i64));
        self.emit(Instruction::I32WrapI64);
      } else {
        self.emit(Instruction::LocalGet(idx_f64.expect("f64 index local")));
        self.emit(Instruction::I32TruncSatF64U);
      }
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::LocalSet(byte_f));

      if needs_coll_drop {
        self.emit_rc_drop(buf_tmp);
      }
      self.emit(Instruction::LocalGet(byte_f));
    }
    self.emit(Instruction::Else);
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_buffer_slice(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 || args.len() > 3 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`&buffer:slice` expects 2 or 3 arguments, got {}", args.len()),
      ));
    }
    self.emit_expr(&args[0])?;
    let buf_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(buf_tmp));

    self.emit_expr(&args[1])?;
    let from_f = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(from_f));

    let end_opt_tmp: Option<(u32, bool)> = if args.len() == 3 {
      let arg2_eff = self.effective_type(&args[2]);
      self.emit_expr(&args[2])?;
      if wasm_val_type(arg2_eff.as_ref()) == ValType::I32 {
        let opt_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(opt_ptr));
        Some((opt_ptr, true))
      } else {
        let to_f = self.alloc_local(ValType::F64);
        self.emit(Instruction::LocalSet(to_f));
        Some((to_f, false))
      }
    } else {
      None
    };

    // Validate `from_f` is a finite non-negative integer.
    self.emit(Instruction::LocalGet(from_f));
    self.emit(Instruction::LocalGet(from_f));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::LocalGet(from_f));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::LocalGet(from_f));
    self.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32Or);
    self.emit_trap_if();

    let len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(buf_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len));

    let from_raw = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(from_f));
    self.emit(Instruction::I32TruncSatF64U);
    self.emit(Instruction::LocalSet(from_raw));

    // start_i = min(from_raw, len)
    let start_i = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(from_raw));
    self.emit(Instruction::LocalGet(len));
    self.emit(Instruction::LocalGet(from_raw));
    self.emit(Instruction::LocalGet(len));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalSet(start_i));

    let end_i = self.alloc_local(ValType::I32);
    if let Some((arg2_local, is_option)) = end_opt_tmp {
      if is_option {
        let arg2_eff = self.effective_type(&args[2]);
        let opt_layout = self.resolve_enum_layout(None, arg2_eff.as_ref(), None)?;
        let some_idx = opt_layout
          .resolve_variant_index(&EdnTag::new("some"), Some(0))
          .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some`"))?;
        self.emit(Instruction::LocalGet(arg2_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Const(some_idx as i32));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        {
          let to_f = self.alloc_local(ValType::F64);
          self.emit(Instruction::LocalGet(arg2_local));
          self.emit(Instruction::F64Load(mem_f64(EnumLayout::payload_offset(0))));
          self.emit(Instruction::LocalSet(to_f));
          if !args[2].borrowed {
            self.emit_rc_drop(arg2_local);
          }
          self.emit(Instruction::LocalGet(to_f));
          self.emit(Instruction::LocalGet(to_f));
          self.emit(Instruction::F64Trunc);
          self.emit(Instruction::F64Ne);
          self.emit(Instruction::LocalGet(to_f));
          self.emit(Instruction::F64Const(Ieee64::from(0.0)));
          self.emit(Instruction::F64Lt);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(to_f));
          self.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
          self.emit(Instruction::F64Eq);
          self.emit(Instruction::I32Or);
          self.emit_trap_if();

          let to_raw = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(to_f));
          self.emit(Instruction::I32TruncSatF64U);
          self.emit(Instruction::LocalSet(to_raw));
          self.emit(Instruction::LocalGet(to_raw));
          self.emit(Instruction::LocalGet(len));
          self.emit(Instruction::LocalGet(to_raw));
          self.emit(Instruction::LocalGet(len));
          self.emit(Instruction::I32LtU);
          self.emit(Instruction::Select);
        }
        self.emit(Instruction::Else);
        {
          if !args[2].borrowed {
            self.emit_rc_drop(arg2_local);
          }
          self.emit(Instruction::LocalGet(len));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::LocalSet(end_i));
      } else {
        let to_f = arg2_local;
        self.emit(Instruction::LocalGet(to_f));
        self.emit(Instruction::LocalGet(to_f));
        self.emit(Instruction::F64Trunc);
        self.emit(Instruction::F64Ne);
        self.emit(Instruction::LocalGet(to_f));
        self.emit(Instruction::F64Const(Ieee64::from(0.0)));
        self.emit(Instruction::F64Lt);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::LocalGet(to_f));
        self.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
        self.emit(Instruction::F64Eq);
        self.emit(Instruction::I32Or);
        self.emit_trap_if();

        let to_raw = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(to_f));
        self.emit(Instruction::I32TruncSatF64U);
        self.emit(Instruction::LocalSet(to_raw));
        self.emit(Instruction::LocalGet(to_raw));
        self.emit(Instruction::LocalGet(len));
        self.emit(Instruction::LocalGet(to_raw));
        self.emit(Instruction::LocalGet(len));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::Select);
        self.emit(Instruction::LocalSet(end_i));
      }
    } else {
      self.emit(Instruction::LocalGet(len));
      self.emit(Instruction::LocalSet(end_i));
    }

    let slice_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(end_i));
    self.emit(Instruction::LocalGet(start_i));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalGet(end_i));
    self.emit(Instruction::LocalGet(start_i));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalSet(slice_len));

    let dst = self.emit_alloc_bytes_of_len(slice_len, DESC_BUFFER);
    let i_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(slice_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(buf_tmp));
      self.emit(Instruction::LocalGet(start_i));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::I32Store8(mem_u8(12)));

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    if !args[0].borrowed {
      self.emit_rc_drop(buf_tmp);
    }
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_buffer_concat(
    &mut self,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(a_expr)?;
    let a_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(a_tmp));

    self.emit_expr(b_expr)?;
    let b_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(b_tmp));

    let len_a = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(a_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_a));

    let len_b = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(b_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_b));

    let total = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(len_a));
    self.emit(Instruction::LocalGet(len_b));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalSet(total));

    let dst = self.emit_alloc_bytes_of_len(total, DESC_BUFFER);
    let i_tmp = self.alloc_local(ValType::I32);

    // Copy bytes from a_tmp.
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_a));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(a_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::I32Store8(mem_u8(12)));

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    // Copy bytes from b_tmp at offset len_a.
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_b));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(len_a));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(b_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::I32Store8(mem_u8(12)));

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    if !a_expr.borrowed {
      self.emit_rc_drop(a_tmp);
    }
    if !b_expr.borrowed {
      self.emit_rc_drop(b_tmp);
    }
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }
}
