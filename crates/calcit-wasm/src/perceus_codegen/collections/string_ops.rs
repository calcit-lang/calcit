//! Core `String` indexing, search, comparison, and concatenation helpers for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  pub(crate) fn emit_local_to_str(
    &mut self,
    val_local: u32,
    ty: &CalcitTypeAnnotation,
    tag_with_colon: bool,
    allow_nil_and_unit: bool,
  ) -> Result<u32, PerceusCodegenError> {
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.emit_local_to_str(val_local, expanded.as_ref(), tag_with_colon, allow_nil_and_unit);
    }

    match ty {
      CalcitTypeAnnotation::String => Ok(val_local),
      CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => {
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::Call(FN_F64_TO_STR));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Bool => {
        let (t_addr, t_len) = self.registry.lookup_string(b"true");
        let (f_addr, f_len) = self.registry.lookup_string(b"false");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(t_addr));
        self.emit(Instruction::I32Const(t_len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(f_addr));
        self.emit(Instruction::I32Const(f_len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Tag => {
        let out = self.alloc_local(ValType::I32);
        let mut open_ifs = 0usize;
        for (name, &id) in &self.registry.tag_ids {
          let rendered = if tag_with_colon { format!(":{name}") } else { name.clone() };
          let (addr, len) = self.registry.lookup_string(rendered.as_bytes());
          self.emit(Instruction::LocalGet(val_local));
          self.emit(Instruction::I32Const(id));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Result(ValType::I32)));
          self.block_depth += 1;
          open_ifs += 1;
          self.emit(Instruction::I32Const(addr));
          self.emit(Instruction::I32Const(len));
          self.emit(Instruction::Call(FN_STR_FROM_RODATA));
          self.emit(Instruction::Else);
        }
        if self.codecs.fn_turn_tag != 0 {
          let node = self.alloc_local(ValType::I32);
          let found_len = self.alloc_local(ValType::I32);
          let (e_addr, e_len) = self.registry.lookup_string(b"");
          self.emit(Instruction::I32Const(DYN_TAG_HEAD_ADDR));
          self.emit(Instruction::I32Load(mem_i32(0)));
          self.emit(Instruction::LocalSet(node));
          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(node));
            self.emit(Instruction::I32Eqz);
            self.emit(Instruction::BrIf(1));

            self.emit(Instruction::LocalGet(node));
            self.emit(Instruction::I32Load(mem_i32(4)));
            self.emit(Instruction::LocalGet(val_local));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::BrIf(1));

            self.emit(Instruction::LocalGet(node));
            self.emit(Instruction::I32Load(mem_i32(0)));
            self.emit(Instruction::LocalSet(node));
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(node));
          self.emit(Instruction::If(BlockType::Result(ValType::I32)));
          self.block_depth += 1;
          {
            self.emit(Instruction::LocalGet(node));
            self.emit(Instruction::I32Load(mem_i32(8)));
            self.emit(Instruction::LocalSet(found_len));
            if tag_with_colon {
              let out_len = self.alloc_local(ValType::I32);
              self.emit(Instruction::LocalGet(found_len));
              self.emit(Instruction::I32Const(1));
              self.emit(Instruction::I32Add);
              self.emit(Instruction::LocalSet(out_len));
              let alloc_dst = self.emit_alloc_str_of_len(out_len);
              self.emit(Instruction::LocalGet(alloc_dst));
              self.emit(Instruction::I32Const(b':' as i32));
              self.emit(Instruction::I32Store8(mem_u8(12)));
              self.emit(Instruction::LocalGet(found_len));
              self.emit(Instruction::I32Const(0));
              self.emit(Instruction::I32GtU);
              self.emit(Instruction::If(BlockType::Empty));
              self.block_depth += 1;
              self.emit(Instruction::LocalGet(alloc_dst));
              self.emit(Instruction::I32Const(13));
              self.emit(Instruction::I32Add);
              self.emit(Instruction::LocalGet(node));
              self.emit(Instruction::I32Const(12));
              self.emit(Instruction::I32Add);
              self.emit(Instruction::LocalGet(found_len));
              self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
              self.emit(Instruction::End);
              self.block_depth -= 1;
              self.emit(Instruction::LocalGet(alloc_dst));
            } else {
              let alloc_dst = self.emit_alloc_str_of_len(found_len);
              self.emit(Instruction::LocalGet(found_len));
              self.emit(Instruction::I32Const(0));
              self.emit(Instruction::I32GtU);
              self.emit(Instruction::If(BlockType::Empty));
              self.block_depth += 1;
              self.emit(Instruction::LocalGet(alloc_dst));
              self.emit(Instruction::I32Const(12));
              self.emit(Instruction::I32Add);
              self.emit(Instruction::LocalGet(node));
              self.emit(Instruction::I32Const(12));
              self.emit(Instruction::I32Add);
              self.emit(Instruction::LocalGet(found_len));
              self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
              self.emit(Instruction::End);
              self.block_depth -= 1;
              self.emit(Instruction::LocalGet(alloc_dst));
            }
          }
          self.emit(Instruction::Else);
          {
            self.emit(Instruction::I32Const(e_addr));
            self.emit(Instruction::I32Const(e_len));
            self.emit(Instruction::Call(FN_STR_FROM_RODATA));
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;
        } else {
          let (e_addr, e_len) = self.registry.lookup_string(b"");
          self.emit(Instruction::I32Const(e_addr));
          self.emit(Instruction::I32Const(e_len));
          self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        }
        for _ in 0..open_ifs {
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Symbol => {
        let byte_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(byte_len));
        let out = if tag_with_colon {
          let out_len = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(byte_len));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(out_len));
          let dst = self.emit_alloc_bytes_of_len(out_len, DESC_STRING);
          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::I32Const(b'\'' as i32));
          self.emit(Instruction::I32Store8(mem_u8(12)));
          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::I32Const(13));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(val_local));
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(byte_len));
          self.emit(Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });
          dst
        } else {
          let dst = self.emit_alloc_bytes_of_len(byte_len, DESC_STRING);
          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(val_local));
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(byte_len));
          self.emit(Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });
          dst
        };
        self.emit_rc_drop(val_local);
        Ok(out)
      }
      CalcitTypeAnnotation::Ref(_, _) => {
        self.emit_rc_drop(val_local);
        let (addr, len) = self.registry.lookup_string(b"(&ref ...)");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => {
        self.emit_rc_drop(val_local);
        let (addr, len) = self.registry.lookup_string(b"(&fn)");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Nil if allow_nil_and_unit => {
        let (addr, len) = self.registry.lookup_string(b"");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Unit if allow_nil_and_unit => {
        let (addr, len) = self.registry.lookup_string(b"&unit");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Buffer => self.emit_format_buffer_to_str(val_local),
      CalcitTypeAnnotation::BufList(_) => self.emit_format_buf_list_to_str(val_local),
      CalcitTypeAnnotation::DynTrait(trait_def) => {
        self.emit_rc_drop(val_local);
        let text = format!("(&dyn {})", trait_def.name);
        let (addr, len) = self.registry.lookup_string(text.as_bytes());
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Any => {
        self.emit_rc_drop(val_local);
        let (addr, len) = self.registry.lookup_string(b"(&any-box)");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::EnumDef(_) | CalcitTypeAnnotation::StructDef(_) => {
        let (addr, len) = self.registry.lookup_string(b"");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Never => {
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      _ => {
        if allow_nil_and_unit && let Some(out) = crate::perceus_codecs::try_emit_local_compound_to_str(self, val_local, ty)? {
          return Ok(out);
        }
        Err(PerceusCodegenError::new(
          self.owner,
          format!("cannot format type `{ty:?}` to string in Perceus RC WASM backend"),
        ))
      }
    }
  }

  pub(in crate::perceus_codegen) fn emit_str_is_blank(&mut self, expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));
    let s_len = self.emit_load_collection_len(s_tmp);
    let pos = self.alloc_local(ValType::I32);
    let step = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(pos));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(pos));
      self.emit(Instruction::LocalGet(s_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));
      self.emit_utf8_ws_len_at(s_tmp, pos, s_len);
      self.emit(Instruction::LocalTee(step));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::BrIf(1));
      self.emit(Instruction::LocalGet(pos));
      self.emit(Instruction::LocalGet(step));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(pos));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;
    self.emit_rc_drop(s_tmp);
    self.emit(Instruction::LocalGet(pos));
    self.emit(Instruction::LocalGet(s_len));
    self.emit(Instruction::I32GeU);
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_strip_affix(
    &mut self,
    s_expr: &PerceusExpr,
    piece_expr: &PerceusExpr,
    is_suffix: bool,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_ptr));
    self.emit_expr(piece_expr)?;
    let p_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_ptr));

    let s_len = self.emit_load_collection_len(s_ptr);

    let p_len = self.emit_load_collection_len(p_ptr);

    self.emit(Instruction::LocalGet(p_len));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::LocalGet(p_len));
    self.emit(Instruction::LocalGet(s_len));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit_rc_drop(p_ptr);
      self.emit(Instruction::LocalGet(s_ptr));
    }
    self.emit(Instruction::Else);
    {
      let base_off = self.alloc_local(ValType::I32);
      let idx = self.alloc_local(ValType::I32);
      let matched = self.alloc_local(ValType::I32);
      if is_suffix {
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(base_off));
      } else {
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(base_off));
      }
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(idx));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(matched));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::LocalGet(base_off));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));

        self.emit(Instruction::LocalGet(p_ptr));
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));

        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(matched));
        self.emit(Instruction::Br(2));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit_inc_i32(idx);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(matched));
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        let rem_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(rem_len));
        let dst = self.emit_alloc_bytes_of_len(rem_len, DESC_STRING);
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        if !is_suffix {
          self.emit(Instruction::LocalGet(p_len));
          self.emit(Instruction::I32Add);
        }
        self.emit(Instruction::LocalGet(rem_len));
        self.emit(Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });
        self.emit_rc_drop(s_ptr);
        self.emit_rc_drop(p_ptr);
        self.emit(Instruction::LocalGet(dst));
      }
      self.emit(Instruction::Else);
      {
        self.emit_rc_drop(p_ptr);
        self.emit(Instruction::LocalGet(s_ptr));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_variadic(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.is_empty() {
      let (addr, len) = self.registry.lookup_string(b"");
      self.emit(Instruction::I32Const(addr));
      self.emit(Instruction::I32Const(len));
      self.emit(Instruction::Call(FN_STR_FROM_RODATA));
      return Ok(());
    }
    let mut evaluated = Vec::with_capacity(args.len());
    for arg in args {
      let eff = self.effective_type(arg);
      let v_ty = wasm_val_type(eff.as_ref());
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated.push((tmp, eff));
    }
    let reject_nil = evaluated.len() >= 2;
    let mut acc_str: Option<u32> = None;
    for (tmp, eff) in evaluated {
      if reject_nil && matches!(eff.as_ref(), CalcitTypeAnnotation::Nil) {
        self.emit(Instruction::Unreachable);
        return Ok(());
      }
      let part = self.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
      acc_str = Some(if let Some(prev) = acc_str {
        let next = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(prev));
        self.emit(Instruction::LocalGet(part));
        self.emit(Instruction::Call(FN_STR_CONCAT));
        self.emit(Instruction::LocalSet(next));
        next
      } else {
        part
      });
    }
    self.emit(Instruction::LocalGet(acc_str.expect("non-empty args")));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_spaced(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.is_empty() {
      let (addr, len) = self.registry.lookup_string(b"");
      self.emit(Instruction::I32Const(addr));
      self.emit(Instruction::I32Const(len));
      self.emit(Instruction::Call(FN_STR_FROM_RODATA));
      return Ok(());
    }
    let mut evaluated = Vec::with_capacity(args.len());
    for arg in args {
      let eff = self.effective_type(arg);
      let v_ty = wasm_val_type(eff.as_ref());
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated.push((tmp, eff));
    }
    let mut acc_str: Option<u32> = None;
    let (sp_addr, sp_len) = self.registry.lookup_string(b" ");
    for (tmp, eff) in evaluated {
      if matches!(eff.as_ref(), CalcitTypeAnnotation::Nil) {
        continue;
      }
      let part = self.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
      acc_str = Some(if let Some(prev) = acc_str {
        let sp = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(sp_addr));
        self.emit(Instruction::I32Const(sp_len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(sp));
        let with_sp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(prev));
        self.emit(Instruction::LocalGet(sp));
        self.emit(Instruction::Call(FN_STR_CONCAT));
        self.emit(Instruction::LocalSet(with_sp));
        let next = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(with_sp));
        self.emit(Instruction::LocalGet(part));
        self.emit(Instruction::Call(FN_STR_CONCAT));
        self.emit(Instruction::LocalSet(next));
        next
      } else {
        part
      });
    }
    if let Some(res) = acc_str {
      self.emit(Instruction::LocalGet(res));
    } else {
      let (addr, len) = self.registry.lookup_string(b"");
      self.emit(Instruction::I32Const(addr));
      self.emit(Instruction::I32Const(len));
      self.emit(Instruction::Call(FN_STR_FROM_RODATA));
    }
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_internal_str_spaced(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`&str-spaced` expects at least 2 arguments, got {}", args.len()),
      ));
    }
    self.emit_expr(&args[0])?;
    let head_flag = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(head_flag));
    self.emit_str_spaced(&args[1..])?;
    let body = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(body));
    let (sp_addr, sp_len) = self.registry.lookup_string(b" ");
    self.emit(Instruction::LocalGet(head_flag));
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    self.emit(Instruction::LocalGet(body));
    self.emit(Instruction::Else);
    {
      let sp = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(sp_addr));
      self.emit(Instruction::I32Const(sp_len));
      self.emit(Instruction::Call(FN_STR_FROM_RODATA));
      self.emit(Instruction::LocalSet(sp));
      self.emit(Instruction::LocalGet(sp));
      self.emit(Instruction::LocalGet(body));
      self.emit(Instruction::Call(FN_STR_CONCAT));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_copy_range(&mut self, s_local: u32, start_byte: u32, slice_len: u32) -> u32 {
    let dst = self.emit_alloc_str_of_len(slice_len);
    self.emit(Instruction::LocalGet(slice_len));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(s_local));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(start_byte));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(slice_len));
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    dst
  }

  pub(in crate::perceus_codegen) fn emit_str_slice(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 || args.len() > 3 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`&str:slice` expects 2 or 3 arguments, got {}", args.len()),
      ));
    }
    self.emit_expr(&args[0])?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(&args[1])?;
    let from_f = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(from_f));

    // Evaluate optional 3rd argument eagerly BEFORE validating `from_f` so argument
    // side-effects run in left-to-right order even when `from_f` is invalid.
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
    self.emit(Instruction::LocalGet(from_f));
    self.emit(Instruction::I32TruncSatF64S);
    let from_char = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(from_char));

    let end_byte = self.alloc_local(ValType::I32);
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
          self.emit_rc_drop(arg2_local);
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
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::LocalGet(to_f));
          self.emit(Instruction::I32TruncSatF64S);
          self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
        }
        self.emit(Instruction::Else);
        {
          self.emit_rc_drop(arg2_local);
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::LocalSet(end_byte));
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
        self.emit(Instruction::LocalGet(to_f));
        self.emit(Instruction::I32TruncSatF64S);
        let to_char = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(to_char));
        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(to_char));
        self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
        self.emit(Instruction::LocalSet(end_byte));
      }
    } else {
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(end_byte));
    }

    let start_byte = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::LocalGet(from_char));
    self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
    self.emit(Instruction::LocalSet(start_byte));

    let slice_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(end_byte));
    self.emit(Instruction::LocalGet(start_byte));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalGet(end_byte));
    self.emit(Instruction::LocalGet(start_byte));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalSet(slice_len));

    let dst = self.emit_str_copy_range(s_tmp, start_byte, slice_len);
    self.emit_rc_drop(s_tmp);
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_rest(&mut self, s_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    let start_byte = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
    self.emit(Instruction::LocalSet(start_byte));

    let slice_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalGet(start_byte));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::LocalSet(slice_len));

    let dst = self.emit_str_copy_range(s_tmp, start_byte, slice_len);
    self.emit_rc_drop(s_tmp);
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_last(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    s_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_str_nth_impl(expr_ty, s_expr, None, true)
  }

  pub(in crate::perceus_codegen) fn emit_str_nth_or_first(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    s_expr: &PerceusExpr,
    idx_expr: Option<&PerceusExpr>,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_str_nth_impl(expr_ty, s_expr, idx_expr, false)
  }

  pub(in crate::perceus_codegen) fn emit_str_nth_impl(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    s_expr: &PerceusExpr,
    idx_expr: Option<&PerceusExpr>,
    is_last: bool,
  ) -> Result<(), PerceusCodegenError> {
    let fallback_opt = CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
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

    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    let idx_tmp = self.alloc_local(ValType::I32);
    if let Some(ie) = idx_expr {
      self.emit_expr(ie)?;
      let f_tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalTee(f_tmp));
      self.emit(Instruction::LocalGet(f_tmp));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Ne);
      self.emit(Instruction::LocalGet(f_tmp));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32Or);
      self.emit(Instruction::LocalGet(f_tmp));
      self.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::I32Or);
      self.emit_trap_if();
      self.emit(Instruction::LocalGet(f_tmp));
      self.emit(Instruction::I32TruncSatF64S);
      self.emit(Instruction::LocalSet(idx_tmp));
    } else if is_last {
      // `FN_STR_CHAR_COUNT` consumes its string argument; dup so `s_tmp` stays live for slicing and final drop.
      self.emit_rc_dup(s_tmp);
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
      self.emit(Instruction::I32TruncSatF64S);
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(idx_tmp));
    } else {
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(idx_tmp));
    }

    let b0 = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
      self.emit(Instruction::LocalTee(b0));
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32LtU);
    }
    self.emit(Instruction::Else);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let ch_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(ch_len));

      let ch_ptr = self.emit_str_copy_range(s_tmp, b0, ch_len);
      self.emit_rc_drop(s_tmp);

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
      self.emit(Instruction::LocalGet(ch_ptr));
      self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit_rc_drop(s_tmp);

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

  pub(in crate::perceus_codegen) fn emit_str_contains_index(
    &mut self,
    s_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
    let len_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(len_f64));

    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalTee(idx_f64));
    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32Or);
    self.emit_trap_if();

    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::LocalGet(len_f64));
    self.emit(Instruction::F64Lt);
    Ok(())
  }

  /// Borrowed UTF-8 byte search of `pat_local` in `s_local` starting at `from_local`.
  /// Pushes matching byte index (`>= 0`) or `-1`.
  pub(in crate::perceus_codegen) fn emit_str_find_byte_offset_from(&mut self, s_local: u32, pat_local: u32, from_local: u32) -> u32 {
    let s_len = self.emit_load_collection_len(s_local);

    let p_len = self.emit_load_collection_len(pat_local);

    let found = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(-1));
    self.emit(Instruction::LocalSet(found));

    self.emit(Instruction::LocalGet(p_len));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(from_local));
      self.emit(Instruction::LocalGet(s_len));
      self.emit(Instruction::I32LeU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(from_local));
      self.emit(Instruction::LocalSet(found));
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(p_len));
      self.emit(Instruction::LocalGet(s_len));
      self.emit(Instruction::I32LeU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        let limit = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(limit));

        let pos = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(from_local));
        self.emit(Instruction::LocalSet(pos));

        let j = self.alloc_local(ValType::I32);
        let ok = self.alloc_local(ValType::I32);

        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(pos));
          self.emit(Instruction::LocalGet(limit));
          self.emit(Instruction::I32GtU);
          self.emit(Instruction::BrIf(1));

          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(j));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(ok));

          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(j));
            self.emit(Instruction::LocalGet(p_len));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            self.emit(Instruction::LocalGet(s_local));
            self.emit(Instruction::LocalGet(pos));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalGet(j));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Load8U(mem_u8(12)));

            self.emit(Instruction::LocalGet(pat_local));
            self.emit(Instruction::LocalGet(j));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Load8U(mem_u8(12)));

            self.emit(Instruction::I32Ne);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(ok));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit_inc_i32(j);
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(ok));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(pos));
          self.emit(Instruction::LocalSet(found));
          self.emit(Instruction::Br(2));
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit_inc_i32(pos);
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    found
  }

  pub(in crate::perceus_codegen) fn emit_str_includes(
    &mut self,
    s_expr: &PerceusExpr,
    pat_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(pat_expr)?;
    let p_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_tmp));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let found = self.emit_str_find_byte_offset_from(s_tmp, p_tmp, zero);

    self.emit_rc_drop(s_tmp);
    self.emit_rc_drop(p_tmp);

    self.emit(Instruction::LocalGet(found));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_affix(
    &mut self,
    s_expr: &PerceusExpr,
    pat_expr: &PerceusExpr,
    suffix: bool,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(pat_expr)?;
    let p_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_tmp));

    let s_len = self.emit_load_collection_len(s_tmp);

    let p_len = self.emit_load_collection_len(p_tmp);

    let ok = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(ok));

    self.emit(Instruction::LocalGet(p_len));
    self.emit(Instruction::LocalGet(s_len));
    self.emit(Instruction::I32LeU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      let start = self.alloc_local(ValType::I32);
      if suffix {
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Sub);
      } else {
        self.emit(Instruction::I32Const(0));
      }
      self.emit(Instruction::LocalSet(start));

      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(ok));

      let j = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(j));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(j));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(j));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));

        self.emit(Instruction::LocalGet(p_tmp));
        self.emit(Instruction::LocalGet(j));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));

        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(ok));
        self.emit(Instruction::Br(2));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit_inc_i32(j);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit_rc_drop(s_tmp);
    self.emit_rc_drop(p_tmp);
    self.emit(Instruction::LocalGet(ok));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_find_index(
    &mut self,
    s_expr: &PerceusExpr,
    pat_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(pat_expr)?;
    let p_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_tmp));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let byte_off = self.emit_str_find_byte_offset_from(s_tmp, p_tmp, zero);

    self.emit(Instruction::LocalGet(byte_off));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32LtS);
    self.emit(Instruction::If(BlockType::Result(ValType::F64)));
    self.block_depth += 1;
    {
      self.emit_rc_drop(s_tmp);
      self.emit_rc_drop(p_tmp);
      self.emit(Instruction::F64Const(Ieee64::from(-1.0)));
    }
    self.emit(Instruction::Else);
    {
      // Count UTF-8 leading bytes in s_tmp[0..byte_off]
      let i_tmp = self.alloc_local(ValType::I32);
      let chars = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(chars));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(byte_off));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
        self.emit(Instruction::I32Const(0xC0));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Const(0x80));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::LocalGet(chars));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(chars));

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit_rc_drop(s_tmp);
      self.emit_rc_drop(p_tmp);
      self.emit(Instruction::LocalGet(chars));
      self.emit(Instruction::F64ConvertI32U);
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_compare(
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

    let a_len = self.emit_load_collection_len(a_tmp);

    let b_len = self.emit_load_collection_len(b_tmp);

    let min_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(a_len));
    self.emit(Instruction::LocalGet(b_len));
    self.emit(Instruction::LocalGet(a_len));
    self.emit(Instruction::LocalGet(b_len));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalSet(min_len));

    let cmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(cmp));

    let i_tmp = self.alloc_local(ValType::I32);
    let ba = self.alloc_local(ValType::I32);
    let bb = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(min_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(a_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::LocalSet(ba));

      self.emit(Instruction::LocalGet(b_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::LocalSet(bb));

      self.emit(Instruction::LocalGet(ba));
      self.emit(Instruction::LocalGet(bb));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(-1));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalGet(ba));
      self.emit(Instruction::LocalGet(bb));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::Select);
      self.emit(Instruction::LocalSet(cmp));
      self.emit(Instruction::Br(2));
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(cmp));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(a_len));
      self.emit(Instruction::LocalGet(b_len));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(-1));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalGet(a_len));
      self.emit(Instruction::LocalGet(b_len));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::Select);
      self.emit(Instruction::LocalSet(cmp));
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit_rc_drop(a_tmp);
    self.emit_rc_drop(b_tmp);
    self.emit(Instruction::LocalGet(cmp));
    self.emit(Instruction::F64ConvertI32S);
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_find_index_optional(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    s_expr: &PerceusExpr,
    pat_expr: &PerceusExpr,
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
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some`"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none`"))?;

    self.emit_str_find_index(s_expr, pat_expr)?;
    let idx_f = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalTee(idx_f));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::F64Store(mem_f64(EnumLayout::payload_offset(0))));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::Else);
    {
      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_destruct(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    s_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let out_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let none_idx = out_layout
      .resolve_variant_index(&EdnTag::new("none"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "StringDestruct missing `:none`"))?;
    let some_idx = out_layout
      .resolve_variant_index(&EdnTag::new("some"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "StringDestruct missing `:some`"))?;

    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(len_tmp));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit_rc_drop(s_tmp);
      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(out_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(out_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::Else);
    {
      let first_end = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
      self.emit(Instruction::LocalSet(first_end));

      let zero = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(zero));
      let head_str = self.emit_str_copy_range(s_tmp, zero, first_end);

      let tail_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::LocalGet(first_end));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(tail_len));
      let tail_str = self.emit_str_copy_range(s_tmp, first_end, tail_len);

      self.emit_rc_drop(s_tmp);

      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(out_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(out_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(head_str));
      self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(tail_str));
      self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(1))));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }
}
