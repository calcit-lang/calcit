//! `String` transformation, splitting, padding, trimming, and UTF-8 helpers for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn emit_str_replace(
    &mut self,
    s_expr: &PerceusExpr,
    pat_expr: &PerceusExpr,
    rep_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(pat_expr)?;
    let p_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_tmp));

    self.emit_expr(rep_expr)?;
    let r_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(r_tmp));

    let s_len = self.emit_load_collection_len(s_tmp);

    let p_len = self.emit_load_collection_len(p_tmp);

    let r_len = self.emit_load_collection_len(r_tmp);

    let result = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(p_len));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      // Empty pattern: interleave `r_tmp` around every UTF-8 scalar in a single pre-sized buffer.
      let char_count = self.alloc_local(ValType::I32);
      let b_off = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(char_count));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(b_off));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
        self.emit(Instruction::I32Const(0xC0));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Const(0x80));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::LocalGet(char_count));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(char_count));

        self.emit_inc_i32(b_off);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      let out_len_i64 = self.alloc_local(ValType::I64);
      self.emit(Instruction::LocalGet(s_len));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::LocalGet(char_count));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64Const(1));
      self.emit(Instruction::I64Add);
      self.emit(Instruction::LocalGet(r_len));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64Mul);
      self.emit(Instruction::I64Add);
      self.emit(Instruction::LocalTee(out_len_i64));
      self.emit(Instruction::I64Const((i32::MAX - 20) as i64));
      self.emit(Instruction::I64GtU);
      self.emit_trap_if();

      let out_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(out_len_i64));
      self.emit(Instruction::I32WrapI64);
      self.emit(Instruction::LocalSet(out_len));

      let dst = self.emit_alloc_uninit_string(out_len);
      let write_pos = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(r_tmp));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(r_len));
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
      self.emit(Instruction::LocalGet(r_len));
      self.emit(Instruction::LocalSet(write_pos));

      let b0 = self.alloc_local(ValType::I32);
      let step = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(b_off));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
        self.emit(Instruction::LocalTee(b0));
        self.emit(Instruction::I32Const(0x80));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::Else);
        self.emit(Instruction::LocalGet(b0));
        self.emit(Instruction::I32Const(0xE0));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::Else);
        self.emit(Instruction::LocalGet(b0));
        self.emit(Instruction::I32Const(0xF0));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::LocalSet(step));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(write_pos));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(step));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

        self.emit(Instruction::LocalGet(write_pos));
        self.emit(Instruction::LocalGet(step));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(write_pos));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(write_pos));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(r_len));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

        self.emit(Instruction::LocalGet(write_pos));
        self.emit(Instruction::LocalGet(r_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(write_pos));

        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::LocalGet(step));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(b_off));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit_rc_drop(s_tmp);
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalSet(result));
    }
    self.emit(Instruction::Else);
    {
      // Pass 1: count non-overlapping matches of `p_tmp` in `s_tmp`.
      let match_count = self.alloc_local(ValType::I32);
      let cur = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(match_count));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(cur));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        let hit = self.emit_str_find_byte_offset_from(s_tmp, p_tmp, cur);
        self.emit(Instruction::LocalGet(hit));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::I32LtS);
        self.emit(Instruction::BrIf(1));

        self.emit_inc_i32(match_count);

        self.emit(Instruction::LocalGet(hit));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(cur));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(match_count));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        // Zero matches: return owned `s_tmp` directly with zero allocations.
        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalSet(result));
      }
      self.emit(Instruction::Else);
      {
        // Pass 2: allocate single exact-sized output buffer and copy chunks linearly.
        let out_len_i64 = self.alloc_local(ValType::I64);
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::LocalGet(match_count));
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::LocalGet(r_len));
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::I64Sub);
        self.emit(Instruction::I64Mul);
        self.emit(Instruction::I64Add);
        self.emit(Instruction::LocalTee(out_len_i64));
        self.emit(Instruction::I64Const((i32::MAX - 20) as i64));
        self.emit(Instruction::I64GtU);
        self.emit_trap_if();

        let out_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(out_len_i64));
        self.emit(Instruction::I32WrapI64);
        self.emit(Instruction::LocalSet(out_len));

        let dst = self.emit_alloc_uninit_string(out_len);
        let write_pos = self.alloc_local(ValType::I32);
        let chunk_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(cur));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(write_pos));

        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          let hit = self.emit_str_find_byte_offset_from(s_tmp, p_tmp, cur);
          self.emit(Instruction::LocalGet(hit));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32LtS);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          {
            self.emit(Instruction::LocalGet(s_len));
            self.emit(Instruction::LocalGet(cur));
            self.emit(Instruction::I32Sub);
            self.emit(Instruction::LocalSet(chunk_len));

            self.emit(Instruction::LocalGet(dst));
            self.emit(Instruction::LocalGet(write_pos));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Const(12));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalGet(s_tmp));
            self.emit(Instruction::LocalGet(cur));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Const(12));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalGet(chunk_len));
            self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
            self.emit(Instruction::Br(2));
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit(Instruction::LocalGet(hit));
          self.emit(Instruction::LocalGet(cur));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(chunk_len));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(write_pos));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::LocalGet(cur));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(chunk_len));
          self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

          self.emit(Instruction::LocalGet(write_pos));
          self.emit(Instruction::LocalGet(chunk_len));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(write_pos));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(write_pos));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(r_tmp));
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(r_len));
          self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

          self.emit(Instruction::LocalGet(write_pos));
          self.emit(Instruction::LocalGet(r_len));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(write_pos));

          self.emit(Instruction::LocalGet(hit));
          self.emit(Instruction::LocalGet(p_len));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(cur));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit_rc_drop(s_tmp);
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalSet(result));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit_rc_drop(p_tmp);
    self.emit_rc_drop(r_tmp);
    self.emit(Instruction::LocalGet(result));
    Ok(())
  }

  /// Pushes the UTF-8 byte length (`1`, `2`, `3`, or `0` if non-whitespace) of the Unicode
  /// `White_Space` codepoint starting at `s_local + 12 + pos_local` (bounded by `end_local`).
  pub(in crate::perceus_codegen) fn emit_utf8_ws_len_at(&mut self, s_local: u32, pos_local: u32, end_local: u32) {
    let b0 = self.alloc_local(ValType::I32);
    let b1 = self.alloc_local(ValType::I32);
    let b2 = self.alloc_local(ValType::I32);

    self.emit(Instruction::LocalGet(s_local));
    self.emit(Instruction::LocalGet(pos_local));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Load8U(mem_u8(12)));
    self.emit(Instruction::LocalTee(b0));
    self.emit(Instruction::I32Const(0x80));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      // ASCII whitespace: ' ' (0x20) or '\t'..='\r' (0x09..=0x0D) -> 1 byte, else 0
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Const(0x20));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Const(0x09));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::I32Const(5));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::I32Or);
    }
    self.emit(Instruction::Else);
    {
      // 2-byte UTF-8 whitespace: U+0085 (C2 85) or U+00A0 (C2 A0)
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Const(0xC2));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::LocalGet(pos_local));
      self.emit(Instruction::I32Const(2));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(end_local));
      self.emit(Instruction::I32LeU);
      self.emit(Instruction::I32And);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(s_local));
        self.emit(Instruction::LocalGet(pos_local));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(13)));
        self.emit(Instruction::LocalSet(b1));

        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalGet(b1));
        self.emit(Instruction::I32Const(0x85));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::LocalGet(b1));
        self.emit(Instruction::I32Const(0xA0));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::Select);
      }
      self.emit(Instruction::Else);
      {
        // 3-byte UTF-8 whitespace:
        // U+1680 (E1 9A 80), U+2000..=U+200A / U+2028 / U+2029 / U+202F (E2 80 xx),
        // U+205F (E2 81 9F), U+3000 (E3 80 80)
        self.emit(Instruction::LocalGet(pos_local));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(end_local));
        self.emit(Instruction::I32LeU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(s_local));
          self.emit(Instruction::LocalGet(pos_local));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(13)));
          self.emit(Instruction::LocalSet(b1));

          self.emit(Instruction::LocalGet(s_local));
          self.emit(Instruction::LocalGet(pos_local));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(14)));
          self.emit(Instruction::LocalSet(b2));

          // E1 9A 80
          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0xE1));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(b1));
          self.emit(Instruction::I32Const(0x9A));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);

          // E2 80 (80..=8A | A8 | A9 | AF)
          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0xE2));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(b1));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::I32Const(11));
          self.emit(Instruction::I32LtU);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0xA8));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0xA9));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0xAF));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);

          // E2 81 9F
          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0xE2));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(b1));
          self.emit(Instruction::I32Const(0x81));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0x9F));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);

          // E3 80 80
          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0xE3));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(b1));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);

          let is_ws3 = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(is_ws3));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalGet(is_ws3));
          self.emit(Instruction::Select);
        }
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
  }

  pub(in crate::perceus_codegen) fn emit_str_trim(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.is_empty() || args.len() > 2 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`trim` expects 1 or 2 arguments, got {}", args.len()),
      ));
    }
    self.emit_expr(&args[0])?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    let pat_tmp = if args.len() == 2 {
      self.emit_expr(&args[1])?;
      let p = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(p));
      Some(p)
    } else {
      None
    };

    let s_len = self.emit_load_collection_len(s_tmp);

    let start = self.alloc_local(ValType::I32);
    let end = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(start));
    self.emit(Instruction::LocalGet(s_len));
    self.emit(Instruction::LocalSet(end));

    if let Some(p_tmp) = pat_tmp {
      let p_len = self.emit_load_collection_len(p_tmp);

      // Native `trim` requires the 2nd argument to be a single Unicode scalar (1 UTF-8 codepoint).
      // Trap if `p_len == 0` or `p_len != utf8_scalar_byte_len(p_tmp[12])`.
      let first_b = self.alloc_local(ValType::I32);
      let expected_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(p_len));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(p_tmp));
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::LocalTee(first_b));
      self.emit(Instruction::I32Const(0x80));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Else);
      self.emit(Instruction::LocalGet(first_b));
      self.emit(Instruction::I32Const(0xE0));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(2));
      self.emit(Instruction::Else);
      self.emit(Instruction::LocalGet(first_b));
      self.emit(Instruction::I32Const(0xF0));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::Else);
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::End);
      self.block_depth -= 1;
      self.emit(Instruction::End);
      self.block_depth -= 1;
      self.emit(Instruction::End);
      self.block_depth -= 1;
      self.emit(Instruction::LocalSet(expected_len));

      self.emit(Instruction::LocalGet(p_len));
      self.emit(Instruction::LocalGet(expected_len));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let j = self.alloc_local(ValType::I32);
      let m_ok = self.alloc_local(ValType::I32);

      // Trim leading matches of `p_tmp`
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32GtU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(j));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::LocalSet(m_ok));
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
          self.emit(Instruction::LocalSet(m_ok));
          self.emit(Instruction::Br(2));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit_inc_i32(j);
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit(Instruction::LocalGet(m_ok));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(start));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      // Trim trailing matches of `p_tmp`
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32GtU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(j));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::LocalSet(m_ok));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::LocalGet(p_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::LocalGet(end));
          self.emit(Instruction::LocalGet(p_len));
          self.emit(Instruction::I32Sub);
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
          self.emit(Instruction::LocalSet(m_ok));
          self.emit(Instruction::Br(2));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit_inc_i32(j);
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit(Instruction::LocalGet(m_ok));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(end));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit_rc_drop(p_tmp);
    } else {
      let step_tmp = self.alloc_local(ValType::I32);
      let cp_start = self.alloc_local(ValType::I32);

      // Trim leading ASCII & Unicode White_Space scalar values
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));
        self.emit_utf8_ws_len_at(s_tmp, start, end);
        self.emit(Instruction::LocalTee(step_tmp));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(step_tmp));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(start));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      // Trim trailing ASCII & Unicode White_Space scalar values
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::I32LeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(cp_start));

        // Walk back across UTF-8 continuation bytes (`(b & 0xC0) == 0x80`)
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(cp_start));
          self.emit(Instruction::LocalGet(start));
          self.emit(Instruction::I32LeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::LocalGet(cp_start));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(12)));
          self.emit(Instruction::I32Const(0xC0));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Ne);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(cp_start));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(cp_start));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit_utf8_ws_len_at(s_tmp, cp_start, end);
        self.emit(Instruction::LocalTee(step_tmp));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(cp_start));
        self.emit(Instruction::LocalGet(step_tmp));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(cp_start));
        self.emit(Instruction::LocalSet(end));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }

    let out_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(end));
    self.emit(Instruction::LocalGet(start));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::LocalSet(out_len));

    let dst = self.emit_str_copy_range(s_tmp, start, out_len);
    self.emit_rc_drop(s_tmp);
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_char_from_code(&mut self, code_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(code_expr)?;
    let cf = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(cf));

    // Must be integer in `0..=0x10FFFF` excluding UTF-16 surrogates `0xD800..=0xDFFF`.
    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);

    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::F64Const(Ieee64::from(1_114_111.0)));
    self.emit(Instruction::F64Le);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::F64Const(Ieee64::from(55_296.0)));
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::F64Const(Ieee64::from(57_343.0)));
    self.emit(Instruction::F64Gt);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::I32And);

    self.emit(Instruction::I32Eqz);
    self.emit_trap_if();

    let cp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::I32TruncF64U);
    self.emit(Instruction::LocalSet(cp));

    let len_local = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(cp));
    self.emit(Instruction::I32Const(0x80));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(len_local));
      let dst = self.emit_alloc_bytes_of_len(len_local, DESC_STRING);
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(cp));
      self.emit(Instruction::I32Store8(mem_u8(12)));
      self.emit(Instruction::LocalGet(dst));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(cp));
      self.emit(Instruction::I32Const(0x800));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::LocalSet(len_local));
        let dst = self.emit_alloc_bytes_of_len(len_local, DESC_STRING);
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(cp));
        self.emit(Instruction::I32Const(6));
        self.emit(Instruction::I32ShrU);
        self.emit(Instruction::I32Const(0xC0));
        self.emit(Instruction::I32Or);
        self.emit(Instruction::I32Store8(mem_u8(12)));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(cp));
        self.emit(Instruction::I32Const(0x3F));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Const(0x80));
        self.emit(Instruction::I32Or);
        self.emit(Instruction::I32Store8(mem_u8(13)));
        self.emit(Instruction::LocalGet(dst));
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(cp));
        self.emit(Instruction::I32Const(0x10000));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        {
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::LocalSet(len_local));
          let dst = self.emit_alloc_bytes_of_len(len_local, DESC_STRING);
          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32ShrU);
          self.emit(Instruction::I32Const(0xE0));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(12)));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(6));
          self.emit(Instruction::I32ShrU);
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(13)));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(14)));
          self.emit(Instruction::LocalGet(dst));
        }
        self.emit(Instruction::Else);
        {
          self.emit(Instruction::I32Const(4));
          self.emit(Instruction::LocalSet(len_local));
          let dst = self.emit_alloc_bytes_of_len(len_local, DESC_STRING);
          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(18));
          self.emit(Instruction::I32ShrU);
          self.emit(Instruction::I32Const(0xF0));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(12)));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32ShrU);
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(13)));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(6));
          self.emit(Instruction::I32ShrU);
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(14)));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(15)));
          self.emit(Instruction::LocalGet(dst));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_get_char_code(&mut self, s_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_ptr = self.alloc_local(ValType::I32);
    let byte_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(s_ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(byte_len));
    self.emit(Instruction::I32Eqz);
    self.emit_trap_if();

    let b0 = self.alloc_local(ValType::I32);
    let cp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_ptr));
    self.emit(Instruction::I32Load8U(mem_u8(12)));
    self.emit(Instruction::LocalTee(b0));
    self.emit(Instruction::I32Const(0x80));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(byte_len));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Ne);
      self.emit_trap_if();
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::LocalSet(cp));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Const(0xE0));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(byte_len));
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Ne);
        self.emit_trap_if();

        self.emit(Instruction::LocalGet(b0));
        self.emit(Instruction::I32Const(0x1F));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Const(6));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::I32Load8U(mem_u8(13)));
        self.emit(Instruction::I32Const(0x3F));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::LocalSet(cp));
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(b0));
        self.emit(Instruction::I32Const(0xF0));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(byte_len));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Ne);
          self.emit_trap_if();

          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0x0F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::LocalGet(s_ptr));
          self.emit(Instruction::I32Load8U(mem_u8(13)));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(6));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(s_ptr));
          self.emit(Instruction::I32Load8U(mem_u8(14)));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalSet(cp));
        }
        self.emit(Instruction::Else);
        {
          self.emit(Instruction::LocalGet(byte_len));
          self.emit(Instruction::I32Const(4));
          self.emit(Instruction::I32Ne);
          self.emit_trap_if();

          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0x07));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(18));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::LocalGet(s_ptr));
          self.emit(Instruction::I32Load8U(mem_u8(13)));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(s_ptr));
          self.emit(Instruction::I32Load8U(mem_u8(14)));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(6));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(s_ptr));
          self.emit(Instruction::I32Load8U(mem_u8(15)));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalSet(cp));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit_rc_drop(s_ptr);
    self.emit(Instruction::LocalGet(cp));
    self.emit(Instruction::F64ConvertI32U);
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_escape(&mut self, s_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_ptr = self.alloc_local(ValType::I32);
    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(s_ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));

    // Upper bound byte length is `2 + 2 * s_len`.
    let cap = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_len));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(2));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalSet(cap));

    let dst = self.emit_alloc_bytes_of_len(cap, DESC_STRING);
    let idx = self.alloc_local(ValType::I32);
    let out = self.alloc_local(ValType::I32);
    let ch = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::I32Const(i32::from(b'"')));
    self.emit(Instruction::I32Store8(mem_u8(12)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::LocalSet(out));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(idx));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(idx));
      self.emit(Instruction::LocalGet(s_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(s_ptr));
      self.emit(Instruction::LocalGet(idx));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::LocalSet(ch));

      // Escape `"`, `\`, `\n`, `\t`
      self.emit(Instruction::LocalGet(ch));
      self.emit(Instruction::I32Const(i32::from(b'"')));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::LocalGet(ch));
      self.emit(Instruction::I32Const(i32::from(b'\\')));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::I32Or);
      self.emit(Instruction::LocalGet(ch));
      self.emit(Instruction::I32Const(i32::from(b'\n')));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::I32Or);
      self.emit(Instruction::LocalGet(ch));
      self.emit(Instruction::I32Const(i32::from(b'\t')));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::I32Or);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(out));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(i32::from(b'\\')));
        self.emit(Instruction::I32Store8(mem_u8(12)));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(out));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(i32::from(b'n')));
        self.emit(Instruction::I32Const(i32::from(b't')));
        self.emit(Instruction::LocalGet(ch));
        self.emit(Instruction::I32Const(i32::from(b'\n')));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::Select);
        self.emit(Instruction::LocalGet(ch));
        self.emit(Instruction::LocalGet(ch));
        self.emit(Instruction::I32Const(i32::from(b'\n')));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::LocalGet(ch));
        self.emit(Instruction::I32Const(i32::from(b'\t')));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::Select);
        self.emit(Instruction::I32Store8(mem_u8(13)));

        self.emit(Instruction::LocalGet(out));
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(out));
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(out));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(ch));
        self.emit(Instruction::I32Store8(mem_u8(12)));
        self.emit_inc_i32(out);
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit_inc_i32(idx);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(out));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Const(i32::from(b'"')));
    self.emit(Instruction::I32Store8(mem_u8(12)));
    self.emit_inc_i32(out);

    // Re-copy into exact size-class string so `$free` returns to the exact bucket!
    let zero_off = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero_off));
    let exact = self.emit_str_copy_range(dst, zero_off, out);
    self.emit_rc_drop(dst);
    self.emit_rc_drop(s_ptr);
    self.emit(Instruction::LocalGet(exact));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_pad(
    &mut self,
    s_expr: &PerceusExpr,
    target_expr: &PerceusExpr,
    pad_expr: &PerceusExpr,
    is_left: bool,
  ) -> Result<(), PerceusCodegenError> {
    const MAX_PADDED_LEN: f64 = 536_870_888.0;

    self.emit_expr(s_expr)?;
    let s_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_ptr));
    self.emit_expr(target_expr)?;
    let target_f = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(target_f));
    self.emit_expr(pad_expr)?;
    let pad_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(pad_ptr));

    // Match native `pad_target_len`: reject > MAX_PADDED_LEN, map NaN or <= 0 to 0, else floor.
    self.emit(Instruction::LocalGet(target_f));
    self.emit(Instruction::F64Const(Ieee64::from(MAX_PADDED_LEN)));
    self.emit(Instruction::F64Gt);
    self.emit_trap_if();

    let target_chars = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(target_f));
    self.emit(Instruction::LocalGet(target_f));
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::LocalGet(target_f));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Le);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::Else);
    self.emit(Instruction::LocalGet(target_f));
    self.emit(Instruction::F64Floor);
    self.emit(Instruction::I32TruncSatF64S);
    self.emit(Instruction::End);
    self.block_depth -= 1;
    self.emit(Instruction::LocalSet(target_chars));

    let s_chars = self.alloc_local(ValType::I32);
    self.emit_rc_dup(s_ptr);
    self.emit(Instruction::LocalGet(s_ptr));
    self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
    self.emit(Instruction::I32TruncSatF64S);
    self.emit(Instruction::LocalSet(s_chars));

    let pad_bytes = self.emit_load_collection_len(pad_ptr);

    let res_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(pad_bytes));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::LocalGet(s_chars));
    self.emit(Instruction::LocalGet(target_chars));
    self.emit(Instruction::I32GeS);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit_rc_drop(pad_ptr);
      self.emit(Instruction::LocalGet(s_ptr));
      self.emit(Instruction::LocalSet(res_ptr));
    }
    self.emit(Instruction::Else);
    {
      let needed_chars = self.alloc_local(ValType::I32);
      let pad_chars = self.alloc_local(ValType::I32);
      let full_reps = self.alloc_local(ValType::I32);
      let rem_chars = self.alloc_local(ValType::I32);
      let rem_bytes = self.alloc_local(ValType::I32);
      let s_bytes = self.alloc_local(ValType::I32);
      let total_bytes = self.alloc_local(ValType::I32);
      let aligned = self.alloc_local(ValType::I32);
      let dst_off = self.alloc_local(ValType::I32);
      let rep_i = self.alloc_local(ValType::I32);

      self.emit(Instruction::LocalGet(target_chars));
      self.emit(Instruction::LocalGet(s_chars));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(needed_chars));

      self.emit_rc_dup(pad_ptr);
      self.emit(Instruction::LocalGet(pad_ptr));
      self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
      self.emit(Instruction::I32TruncSatF64S);
      self.emit(Instruction::LocalSet(pad_chars));

      self.emit(Instruction::LocalGet(needed_chars));
      self.emit(Instruction::LocalGet(pad_chars));
      self.emit(Instruction::I32DivU);
      self.emit(Instruction::LocalSet(full_reps));

      self.emit(Instruction::LocalGet(needed_chars));
      self.emit(Instruction::LocalGet(pad_chars));
      self.emit(Instruction::I32RemU);
      self.emit(Instruction::LocalSet(rem_chars));

      self.emit(Instruction::LocalGet(pad_ptr));
      self.emit(Instruction::LocalGet(rem_chars));
      self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
      self.emit(Instruction::LocalSet(rem_bytes));

      self.emit(Instruction::LocalGet(s_ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(s_bytes));

      self.emit(Instruction::LocalGet(full_reps));
      self.emit(Instruction::LocalGet(pad_bytes));
      self.emit(Instruction::I32Mul);
      self.emit(Instruction::LocalGet(rem_bytes));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(s_bytes));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(total_bytes));

      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(19));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Const(-8));
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalTee(aligned));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(res_ptr));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Store(mem_i32(0)));
      self.emit(Instruction::LocalGet(res_ptr));
      self.emit(Instruction::LocalGet(aligned));
      self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const((LARGE_BLOCK_SIZE_TAG << 16) | DESC_STRING));
      self.emit(Instruction::Else);
      self.emit(Instruction::LocalGet(aligned));
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(DESC_STRING));
      self.emit(Instruction::I32Or);
      self.emit(Instruction::End);
      self.block_depth -= 1;
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(res_ptr));
      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(res_ptr));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(dst_off));

      if !is_left {
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(s_bytes));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(s_bytes));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(dst_off));
      }

      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(rep_i));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(rep_i));
        self.emit(Instruction::LocalGet(full_reps));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(pad_ptr));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(pad_bytes));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(pad_bytes));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(dst_off));
        self.emit_inc_i32(rep_i);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(rem_bytes));
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(pad_ptr));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(rem_bytes));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(rem_bytes));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(dst_off));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      if is_left {
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(s_bytes));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
      }

      self.emit_rc_drop(s_ptr);
      self.emit_rc_drop(pad_ptr);
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(res_ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_split(
    &mut self,
    s_expr: &PerceusExpr,
    sep_expr: &PerceusExpr,
    keep_empty: bool,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_ptr));
    self.emit_expr(sep_expr)?;
    let sep_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(sep_ptr));

    let s_len = self.emit_load_collection_len(s_ptr);

    let sep_len = self.emit_load_collection_len(sep_ptr);

    let zero_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero_len));
    let list_ptr = self.emit_alloc_list_of_len(zero_len, DESC_LIST_HEAP);

    self.emit(Instruction::LocalGet(sep_len));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      // Empty separator: split into single UTF-8 scalar strings.
      let pos = self.alloc_local(ValType::I32);
      let next_pos = self.alloc_local(ValType::I32);
      let ch_idx = self.alloc_local(ValType::I32);
      let seg_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(pos));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(ch_idx));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(pos));
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit_inc_i32(ch_idx);

        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::LocalGet(ch_idx));
        self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
        self.emit(Instruction::LocalTee(next_pos));
        self.emit(Instruction::LocalGet(pos));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(seg_len));

        let seg = self.emit_str_copy_range(s_ptr, pos, seg_len);
        let old_len = self.emit_load_collection_len(list_ptr);
        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::I32Const(DESC_LIST_HEAP));
        self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
        self.emit(Instruction::LocalSet(list_ptr));
        self.emit_slot_addr(list_ptr, old_len, 3);
        self.emit(Instruction::LocalGet(seg));
        self.emit(Instruction::I32Store(mem_i32(16)));
        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::LocalGet(old_len));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Store(mem_i32(8)));

        self.emit(Instruction::LocalGet(next_pos));
        self.emit(Instruction::LocalSet(pos));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }
    self.emit(Instruction::Else);
    {
      let cursor = self.alloc_local(ValType::I32);
      let seg_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(cursor));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        let found = self.emit_str_find_byte_offset_from(s_ptr, sep_ptr, cursor);
        self.emit(Instruction::LocalGet(found));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::I32LtS);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(s_len));
          self.emit(Instruction::LocalGet(cursor));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(seg_len));
          if !keep_empty {
            self.emit(Instruction::LocalGet(seg_len));
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::I32GtU);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
          }
          let seg = self.emit_str_copy_range(s_ptr, cursor, seg_len);
          let old_len = self.emit_load_collection_len(list_ptr);
          self.emit(Instruction::LocalGet(list_ptr));
          self.emit(Instruction::I32Const(DESC_LIST_HEAP));
          self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
          self.emit(Instruction::LocalSet(list_ptr));
          self.emit_slot_addr(list_ptr, old_len, 3);
          self.emit(Instruction::LocalGet(seg));
          self.emit(Instruction::I32Store(mem_i32(16)));
          self.emit(Instruction::LocalGet(list_ptr));
          self.emit(Instruction::LocalGet(old_len));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Store(mem_i32(8)));
          if !keep_empty {
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
          self.emit(Instruction::Br(2));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(found));
        self.emit(Instruction::LocalGet(cursor));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(seg_len));
        if !keep_empty {
          self.emit(Instruction::LocalGet(seg_len));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32GtU);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
        }
        let seg = self.emit_str_copy_range(s_ptr, cursor, seg_len);
        let old_len = self.emit_load_collection_len(list_ptr);
        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::I32Const(DESC_LIST_HEAP));
        self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
        self.emit(Instruction::LocalSet(list_ptr));
        self.emit_slot_addr(list_ptr, old_len, 3);
        self.emit(Instruction::LocalGet(seg));
        self.emit(Instruction::I32Store(mem_i32(16)));
        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::LocalGet(old_len));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Store(mem_i32(8)));
        if !keep_empty {
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }

        self.emit(Instruction::LocalGet(found));
        self.emit(Instruction::LocalGet(sep_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(cursor));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit_rc_drop(s_ptr);
    self.emit_rc_drop(sep_ptr);
    self.emit(Instruction::LocalGet(list_ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_str_split_lines(&mut self, s_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_ptr));
    let one = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::LocalSet(one));
    let sep_ptr = self.emit_alloc_bytes_of_len(one, DESC_STRING);
    self.emit(Instruction::LocalGet(sep_ptr));
    self.emit(Instruction::I32Const(i32::from(b'\n')));
    self.emit(Instruction::I32Store8(mem_u8(12)));

    let s_len = self.emit_load_collection_len(s_ptr);

    let zero_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero_len));
    let list_ptr = self.emit_alloc_list_of_len(zero_len, DESC_LIST_HEAP);

    let cursor = self.alloc_local(ValType::I32);
    let seg_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(cursor));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      let found = self.emit_str_find_byte_offset_from(s_ptr, sep_ptr, cursor);
      self.emit(Instruction::LocalGet(found));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32LtS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(cursor));
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(s_len));
          self.emit(Instruction::LocalGet(cursor));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(seg_len));
          let seg = self.emit_str_copy_range(s_ptr, cursor, seg_len);
          let old_len = self.emit_load_collection_len(list_ptr);
          self.emit(Instruction::LocalGet(list_ptr));
          self.emit(Instruction::I32Const(DESC_LIST_HEAP));
          self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
          self.emit(Instruction::LocalSet(list_ptr));
          self.emit_slot_addr(list_ptr, old_len, 3);
          self.emit(Instruction::LocalGet(seg));
          self.emit(Instruction::I32Store(mem_i32(16)));
          self.emit(Instruction::LocalGet(list_ptr));
          self.emit(Instruction::LocalGet(old_len));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Store(mem_i32(8)));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::Br(2));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      // Trim optional '\r' immediately before '\n'.
      self.emit(Instruction::LocalGet(found));
      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalTee(seg_len));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::LocalGet(found));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(11)));
        self.emit(Instruction::I32Const(i32::from(b'\r')));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(seg_len));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(seg_len));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let seg = self.emit_str_copy_range(s_ptr, cursor, seg_len);
      let old_len = self.emit_load_collection_len(list_ptr);
      self.emit(Instruction::LocalGet(list_ptr));
      self.emit(Instruction::I32Const(DESC_LIST_HEAP));
      self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
      self.emit(Instruction::LocalSet(list_ptr));
      self.emit_slot_addr(list_ptr, old_len, 3);
      self.emit(Instruction::LocalGet(seg));
      self.emit(Instruction::I32Store(mem_i32(16)));
      self.emit(Instruction::LocalGet(list_ptr));
      self.emit(Instruction::LocalGet(old_len));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(found));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(cursor));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(s_ptr);
    self.emit_rc_drop(sep_ptr);
    self.emit(Instruction::LocalGet(list_ptr));
    Ok(())
  }
}
