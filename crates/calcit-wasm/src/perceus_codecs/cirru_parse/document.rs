//! Indentation-based Cirru document parser (`$cirru_parse`).

use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{DESC_STRING, FN_ALLOC, FN_FREE, mem_i32, mem_u8};

use super::super::{CodecModulePlan, emit_bytes_eq_const};
use super::arena::{emit_cirru_child_address, emit_cirru_load_leaf_ptr_len};

/// `$cirru_parse(str_ptr: i32) -> arena_ptr_or_0: i32` (borrows `str_ptr`; caller drops `str_ptr`).
pub(in crate::perceus_codecs) fn build_fn_cirru_parse(plan: &CodecModulePlan, io: u32) -> Function {
  // Param 0: str_ptr
  // Locals:
  // 1=arena, 2=base, 3=s_len, 4=pos, 5=line_start, 6=line_end, 7=indent,
  // 8=stack_buf, 9=sp, 10=top_stmt, 11=line_node, 12=attach_node, 13=tmp, 14=c0, 15=is_leaf, 16=token_ptr, 17=token_len
  let mut f = Function::new([(17, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(12));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(2));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(3));

  // Allocate arena (48 bytes), initial nodes (32 * 16 + 8 = 520 bytes), initial children (64 * 4 + 8 = 264 bytes), text_sb, and indent stack (520 bytes)
  f.instruction(&Instruction::I32Const(48));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Const(48 << 16));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::I32Const(520));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(13));
  f.instruction(&Instruction::I32Const((520 << 16) | DESC_STRING));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::I32Store(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(12)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(32));
  f.instruction(&Instruction::I32Store(mem_i32(16)));

  f.instruction(&Instruction::I32Const(264));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(13));
  f.instruction(&Instruction::I32Const((264 << 16) | DESC_STRING));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::I32Store(mem_i32(20)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(24)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(64));
  f.instruction(&Instruction::I32Store(mem_i32(28)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(plan.fn_sb_new));
  f.instruction(&Instruction::I32Store(mem_i32(32)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Store(mem_i32(40)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(36)));

  f.instruction(&Instruction::I32Const(520));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(8));
  f.instruction(&Instruction::I32Const(520 << 16));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(9));
  f.instruction(&Instruction::I32Const(-1));
  f.instruction(&Instruction::LocalSet(10));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(4));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    // Find line_start..line_end (stripping trailing \r)
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b'\n' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(4));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::I32Const(b'\r' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Count leading spaces -> `indent`
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Skip blank lines and `;` comment lines
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b';' as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        // Odd indentation or tab indentation is a Cirru syntax error
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::I32Const(b'\t' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(44)));

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(plan.fn_cirru_parse_items));
        f.instruction(&Instruction::LocalTee(11));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32LtS);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // Pop stack while `sp > 0 && stack[sp - 1].indent >= indent`
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32LtS);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          // Must be indent == 0 and first top-level statement
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GeS);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::Call(io + FN_FREE));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::LocalSet(10));
        }
        f.instruction(&Instruction::Else);
        {
          // Attach `line_node` to `stack[sp - 1].attach_node`
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(12)));
          f.instruction(&Instruction::LocalSet(12));

          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Store(mem_i32(0)));
        }
        f.instruction(&Instruction::End);

        // Push `(indent, tail_or_line_node)` onto indent stack if `sp < 64`
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(64));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalTee(12));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32LtS);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::LocalSet(12));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(13));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Store(mem_i32(12)));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(8));
  f.instruction(&Instruction::Call(io + FN_FREE));

  // Empty document -> error!
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32LtS);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(36)));
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Call(plan.fn_cirru_alloc_node));
  f.instruction(&Instruction::LocalSet(11));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(11));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::Call(plan.fn_cirru_append_form));

  emit_cirru_load_leaf_ptr_len(&mut f, 1, 11, 13, 15, 16, 17);
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(12));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(14));
  emit_cirru_child_address(&mut f, 1, 12, 14, false);
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::LocalSet(10));
  f.instruction(&Instruction::End);

  // Normalize `top_stmt` (`local 10`):
  // 1) Unwrap a parenthesized expression or a bare scalar, preserving empty EDN collections and buffers.
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(13));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(20)));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(14));
    emit_cirru_load_leaf_ptr_len(&mut f, 1, 14, 13, 15, 16, 17);
    f.instruction(&Instruction::LocalGet(15));
    f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    emit_bytes_eq_const(&mut f, 16, 17, b"[]");
    for marker in [b"#{}".as_slice(), b"{}".as_slice(), b"buf".as_slice()] {
      emit_bytes_eq_const(&mut f, 16, 17, marker);
      f.instruction(&Instruction::I32Or);
    }
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::LocalSet(10));
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  // 2) If `top_stmt` is a 2-element list `(do <expr>)`, unwrap `<expr>`.
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(13));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::I32Const(2));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(20)));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(14));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(14));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      // Load leaf ptr for `c0`
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(40)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(32)));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::Select);
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalTee(14));
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b'd' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::I32Load8U(mem_u8(1)));
      f.instruction(&Instruction::I32Const(b'o' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::I32Store(mem_i32(36)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::End);
  f
}
