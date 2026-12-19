//! Cirru AST arena parser and form-comparison helpers.

use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_LIST_HEAP, DESC_STRING, EnumLayout, FN_ALLOC, FN_FREE, FN_RC_DROP, FN_STR_FROM_RODATA, FREE_LIST_MAX_BYTES,
  LARGE_BLOCK_SIZE_TAG, PerceusCodegenError, mem_f64, mem_i32, mem_u8,
};
use cirru_edn::EdnTag;

use super::string_builder::emit_store_str_header;
use super::{CodecModulePlan, cirru_node_list_type, emit_bytes_eq_const, result_str_err_type};

pub(super) fn build_fn_cirru_alloc_node(io: u32) -> Function {
  // Params: 0=arena, 1=kind, 2=a, 3=b
  // Locals: 4=len, 5=cap, 6=old_buf, 7=new_cap, 8=aligned, 9=new_buf, 10=slot
  let mut f = Function::new([(7, ValType::I32)]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(5));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(8));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalSet(9));
    emit_store_str_header(&mut f, 9, 8, 4);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::Call(io + FN_FREE));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(10));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Store(mem_i32(16)));

  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::I32Const(-1));
  f.instruction(&Instruction::I32Store(mem_i32(20)));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::End);
  f
}

/// Reserve the next child slot in a list's contiguous arena slice.
/// Each list with children owns a slice of `count.next_power_of_two()` slots.
/// At capacity the slice is copied into space twice its size, so appending
/// interleaved children allocates and copies a linear number of slots.
pub(super) fn build_fn_cirru_push_child(io: u32) -> Function {
  // Params: 0=arena, 1=parent_idx
  // Locals: 2=p_slot, 3=start, 4=count, 5=c_len, 6=c_cap, 7=req, 8=new_cap, 9=aligned, 10=old_buf, 11=new_buf
  let mut f = Function::new([(10, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalSet(4));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(24)));
  f.instruction(&Instruction::LocalSet(5));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(28)));
  f.instruction(&Instruction::LocalSet(6));

  // A count of zero or a power of two needs a new slice.
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));

  // Reserve max(1, 2 * count) slots at the end of the shared arena.
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(7));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalTee(8));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalTee(8));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(15));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(-8));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalTee(9));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalSet(11));
    emit_store_str_header(&mut f, 11, 9, 5);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(20)));
    f.instruction(&Instruction::LocalSet(10));

    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::Call(io + FN_FREE));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::I32Store(mem_i32(20)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Store(mem_i32(28)));
  }
  f.instruction(&Instruction::End);

  // Copy the old slice, then give the list the newly reserved range.
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(20)));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(20)));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(24)));
  }
  f.instruction(&Instruction::End);

  // Publish the active slice and actual child count.
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Store(mem_i32(16)));

  // Return address of `children[start + count]`
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(20)));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(2));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(8));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::End);
  f
}

/// `$cirru_parse_items(arena: i32, base: i32, line_end: i32, stop_char: i32, depth: i32) -> list_node_idx_or_neg1: i32`
/// Reads/updates cursor at `arena + 44`.
pub(super) fn build_fn_cirru_parse_items(plan: &CodecModulePlan) -> Function {
  // Params: 0=arena, 1=base, 2=line_end, 3=stop_char, 4=depth
  // Locals: 5=list_idx, 6=pos, 7=b, 8=child_idx, 9=tok_start, 10=sb, 11=sb_start, 12=slot_addr
  let mut f = Function::new([(8, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(64));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(-1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Call(plan.fn_cirru_alloc_node));
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    // Skip spaces
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(44)));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(44)));

    // End of line
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(-1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Br(2));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(i32::from(b',')));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    // The root slot is available as a flag until parsing completes.
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Store(mem_i32(36)));
    f.instruction(&Instruction::End);

    // ')'
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(b')' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(-1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(44)));
      f.instruction(&Instruction::Br(2));
    }
    f.instruction(&Instruction::End);

    // '('
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(b'(' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(44)));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(b')' as i32));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_cirru_parse_items));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32LtS);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(-1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Store(mem_i32(0)));
      f.instruction(&Instruction::Br(1));
    }
    f.instruction(&Instruction::End);

    // '$' followed by space or EOL -> tail list!
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(b'$' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(1)));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(44)));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(plan.fn_cirru_parse_items));
        f.instruction(&Instruction::LocalTee(8));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32LtS);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(-1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Store(mem_i32(0)));

        // Record tail_idx in `aux` (`node + 20`) so indented blocks attach to `$` tail!
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Store(mem_i32(20)));

        f.instruction(&Instruction::Br(3));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    // '"' -> quoted Cirru string token
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(b'"' as i32));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(32)));
      f.instruction(&Instruction::LocalTee(10));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(11));

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(-1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(6));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(b'"' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(b'\\' as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(-1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load8U(mem_u8(0)));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(6));

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'n' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(b'\n' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b't' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(b'\t' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'r' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Const(b'\r' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'"' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'\'' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(b'\\' as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);
          f.instruction(&Instruction::I32Const(-1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::Else);
        {
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Store(mem_i32(44)));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::Call(plan.fn_cirru_alloc_node));
      f.instruction(&Instruction::LocalSet(8));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Store(mem_i32(0)));
      f.instruction(&Instruction::Br(1));
    }
    f.instruction(&Instruction::End);

    // Bare token
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalSet(9));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::LocalTee(7));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::I32Eq);
      for delim in *b"()\"" {
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(delim as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
      }
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Store(mem_i32(44)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::Call(plan.fn_cirru_alloc_node));
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Store(mem_i32(0)));

    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::End);
  f
}

/// Append a fully parsed form, splicing comma lists into their enclosing list.
pub(super) fn build_fn_cirru_append_form(plan: &CodecModulePlan) -> Function {
  // Params: 0=arena, 1=destination, 2=form
  let mut f = Function::new([(11, ValType::I32)]);
  let slot = 3;
  let leaf = 4;
  let ptr = 5;
  let len = 6;
  let start = 7;
  let count = 8;
  let index = 9;
  let splice = 10;
  let child = 11;
  let child_slot = 12;
  let destination = 13;
  emit_cirru_load_leaf_ptr_len(&mut f, 0, 2, slot, leaf, ptr, len);
  f.instruction(&Instruction::LocalGet(leaf));
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_bytes_eq_const(&mut f, ptr, len, b",");
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(leaf));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(slot));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(start));
  f.instruction(&Instruction::LocalGet(slot));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(count));
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_cirru_child_address(&mut f, 0, start, index, false);
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::LocalSet(child));
  emit_cirru_load_leaf_ptr_len(&mut f, 0, child, child_slot, leaf, ptr, len);
  f.instruction(&Instruction::LocalGet(leaf));
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_bytes_eq_const(&mut f, ptr, len, b",");
  f.instruction(&Instruction::LocalSet(splice));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(splice));
  f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::LocalSet(index));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Else);
  // Reset the count. The first append reserves a fresh slice, leaving the
  // previous one intact while its children are traversed.
  f.instruction(&Instruction::LocalGet(slot));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(16)));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalSet(destination));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::LocalGet(count));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::BrIf(1));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(destination));
  emit_cirru_child_address(&mut f, 0, start, index, false);
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::Call(plan.fn_cirru_append_form));
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(index));
  f.instruction(&Instruction::Br(0));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(splice));
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Store(mem_i32(0)));
  f.instruction(&Instruction::End);
  f
}

/// `$cirru_free_arena(arena: i32)`
pub(super) fn build_fn_cirru_free_arena(plan: &CodecModulePlan, io: u32) -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::Call(io + FN_FREE));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(20)));
  f.instruction(&Instruction::Call(io + FN_FREE));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(32)));
  f.instruction(&Instruction::Call(plan.fn_sb_free));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_FREE));
  f.instruction(&Instruction::End);
  f
}

/// `$cirru_parse(str_ptr: i32) -> arena_ptr_or_0: i32` (borrows `str_ptr`; caller drops `str_ptr`).
pub(super) fn build_fn_cirru_parse(plan: &CodecModulePlan, io: u32) -> Function {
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

// Helpers for inspecting Cirru AST arena nodes inside WASM functions:
pub(super) fn emit_cirru_load_leaf_ptr_len(f: &mut Function, arena: u32, node_idx: u32, slot: u32, is_leaf: u32, ptr: u32, len: u32) {
  f.instruction(&Instruction::LocalGet(arena));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(node_idx));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(slot));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::LocalTee(is_leaf));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(arena));
    f.instruction(&Instruction::I32Load(mem_i32(40)));
    f.instruction(&Instruction::LocalGet(arena));
    f.instruction(&Instruction::I32Load(mem_i32(32)));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(slot));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalGet(slot));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(ptr));

    f.instruction(&Instruction::LocalGet(slot));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalSet(len));
  }
  f.instruction(&Instruction::End);
}

pub(super) fn emit_cirru_child_address(f: &mut Function, arena: u32, start: u32, index: u32, skip_head: bool) {
  f.instruction(&Instruction::LocalGet(arena));
  f.instruction(&Instruction::I32Load(mem_i32(20)));
  f.instruction(&Instruction::LocalGet(start));
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(2));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(if skip_head { 12 } else { 8 }));
  f.instruction(&Instruction::I32Add);
}

pub(super) fn build_fn_cirru_same_form(recurse: u32, parse_number: u32) -> Function {
  // The ordered syntax distinguishes source records whose field order was
  // erased by decoding into a nominal layout.
  // Param 3 points to the decoder's scratch box. Its payload is already
  // released when this comparison is used.
  let mut f = Function::new([(9, ValType::I32)]);
  let left_slot = 4;
  let left_leaf = 5;
  let left = 6;
  let left_len = 7;
  let right_slot = 8;
  let right_leaf = 9;
  let right = 10;
  let right_len = 11;
  let index = 12;
  emit_cirru_load_leaf_ptr_len(&mut f, 0, 1, left_slot, left_leaf, left, left_len);
  emit_cirru_load_leaf_ptr_len(&mut f, 0, 2, right_slot, right_leaf, right, right_len);

  let fail_if = |f: &mut Function| {
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  };
  f.instruction(&Instruction::LocalGet(left_leaf));
  f.instruction(&Instruction::LocalGet(right_leaf));
  f.instruction(&Instruction::I32Ne);
  fail_if(&mut f);

  f.instruction(&Instruction::LocalGet(left_leaf));
  f.instruction(&Instruction::If(BlockType::Empty));
  for (ptr, len, offset) in [(left, left_len, 8), (right, right_len, 16)] {
    f.instruction(&Instruction::LocalGet(ptr));
    f.instruction(&Instruction::LocalGet(len));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(offset));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(parse_number));
  }
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::If(BlockType::Empty));
  for offset in [8, 16] {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::F64Load(mem_f64(offset)));
  }
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(left_leaf));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  for (slot, start, count) in [(left_slot, left, left_len), (right_slot, right, right_len)] {
    f.instruction(&Instruction::LocalGet(slot));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::LocalSet(start));
    f.instruction(&Instruction::LocalGet(slot));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalSet(count));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(left_len));
  f.instruction(&Instruction::LocalGet(right_len));
  f.instruction(&Instruction::I32Ne);
  fail_if(&mut f);

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::LocalGet(left_len));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::BrIf(1));
  f.instruction(&Instruction::LocalGet(left_leaf));
  f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
  for ptr in [left, right] {
    f.instruction(&Instruction::LocalGet(ptr));
    f.instruction(&Instruction::LocalGet(index));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(0)));
  }
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::Else);
  f.instruction(&Instruction::LocalGet(0));
  for start in [left, right] {
    emit_cirru_child_address(&mut f, 0, start, index, false);
    f.instruction(&Instruction::I32Load(mem_i32(0)));
  }
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::Call(recurse));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::End);
  fail_if(&mut f);
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(index));
  f.instruction(&Instruction::Br(0));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::End);
  f
}

/// Select the last occurrence of a repeated source key before decoding its value.
pub(super) fn build_fn_cirru_has_later_key(same_form: u32) -> Function {
  // Params: 0=arena, 1=pair list start, 2=pair list count, 3=pair index, 4=scratch box
  let mut f = Function::new([(4, ValType::I32)]);
  let current_key = 5;
  let pair = 6;
  let slot = 7;
  let pair_start = 8;
  let emit_pair_slot = |f: &mut Function| {
    emit_cirru_child_address(f, 0, 1, 3, false);
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::LocalSet(pair));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(pair));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
  };
  let emit_pair_key = |f: &mut Function| {
    f.instruction(&Instruction::LocalGet(slot));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::LocalSet(pair_start));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(20)));
    f.instruction(&Instruction::LocalGet(pair_start));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem_i32(8)));
  };
  emit_pair_slot(&mut f);
  f.instruction(&Instruction::LocalSet(slot));
  emit_pair_key(&mut f);
  f.instruction(&Instruction::LocalSet(current_key));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::BrIf(1));
  emit_pair_slot(&mut f);
  f.instruction(&Instruction::LocalTee(slot));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(slot));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::I32Const(2));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(current_key));
  emit_pair_key(&mut f);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::Call(same_form));
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::Br(0));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::End);
  f
}

/// `$cirru_parse_list(str_ptr: i32) -> arena_ptr_or_0: i32` (borrows `str_ptr`; caller drops `str_ptr`).
/// Parses 0..N top-level Cirru expressions into an arena whose root list index is stored at `arena + 36`.
pub(super) fn build_fn_cirru_parse_list(plan: &CodecModulePlan, io: u32) -> Function {
  // Param 0: str_ptr
  // Locals:
  // 1=arena, 2=base, 3=s_len, 4=pos, 5=line_start, 6=line_end, 7=indent,
  // 8=stack_buf, 9=sp, 10=root_list, 11=line_node, 12=attach_node, 13=tmp,
  // 14=spliced_root, 15=start, 16=count, 17=idx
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

  // Allocate top-level root list node
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Call(plan.fn_cirru_alloc_node));
  f.instruction(&Instruction::LocalSet(10));

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(9));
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

    // Skip blank lines only (`;` is a regular token in Cirru expressions)
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32LtU);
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
        // Top-level statement must have indent == 0
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // Append `line_node` to `root_list`
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::Call(plan.fn_cirru_push_child));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Store(mem_i32(0)));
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

    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(8));
  f.instruction(&Instruction::Call(io + FN_FREE));

  // If any `,` was seen, splice comma forms into a fresh `spliced_root`
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(36)));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Call(plan.fn_cirru_alloc_node));
    f.instruction(&Instruction::LocalSet(14));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(13));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::LocalSet(15));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalSet(16));

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(17));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(17));
      f.instruction(&Instruction::LocalGet(16));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(14));
      emit_cirru_child_address(&mut f, 1, 15, 17, false);
      f.instruction(&Instruction::I32Load(mem_i32(0)));
      f.instruction(&Instruction::Call(plan.fn_cirru_append_form));

      f.instruction(&Instruction::LocalGet(17));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(17));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::LocalSet(10));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::I32Store(mem_i32(36)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::End);
  f
}

/// `$cirru_node_to_val(arena: i32, node_idx: i32) -> val_ptr: i32`
/// Converts an arena node recursively into a Perceus `DESC_STRING` (leaf) or `DESC_LIST_HEAP` (list of `CirruNode`).
pub(super) fn build_fn_cirru_node_to_val(plan: &CodecModulePlan, io: u32) -> Function {
  // Params: 0=arena, 1=node_idx
  // Locals: 2=slot, 3=is_leaf, 4=ptr_or_start, 5=len_or_count, 6=total_bytes, 7=dst_list, 8=idx, 9=child_val
  let mut f = Function::new([(8, ValType::I32)]);

  emit_cirru_load_leaf_ptr_len(&mut f, 0, 1, 2, 3, 4, 5);
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // List node: load start (local 4) and count (local 5)
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(4));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalSet(5));

  // Allocate `DESC_LIST_HEAP` of `count` slots: total_bytes = 16 + (count << 3)
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(6));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(7));
  // Header word1 = ((total_bytes < FREE_LIST_MAX_BYTES ? total_bytes : LARGE_BLOCK_SIZE_TAG) << 16) | DESC_LIST_HEAP
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Store(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(8));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    emit_cirru_child_address(&mut f, 0, 4, 8, false);
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::Call(plan.fn_cirru_node_to_val));
    f.instruction(&Instruction::LocalSet(9));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64Store(mem_f64(16)));

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(8));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::End);
  f
}

/// `$cirru_parse_list_entry(str_ptr: i32) -> Result<List<CirruNode>, String>: i32` (consumes `str_ptr`).
pub(super) fn build_fn_cirru_parse_list_entry(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let list_ty = cirru_node_list_type();
  let res_ty = result_str_err_type(list_ty);
  let r_layout = env
    .registry
    .lookup_enum_spec(None, res_ty.as_ref(), None)
    .ok_or_else(|| PerceusCodegenError::new("$cirru_parse_list_entry", "missing Result<List<CirruNode>, String> layout"))?;
  let ok_idx = r_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
  let err_idx = r_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
  let (err_addr, err_len) = env.registry.lookup_string(b"parse-cirru-list failed: invalid Cirru syntax");

  // Param 0: str_ptr; Locals: 1=arena, 2=list_ptr, 3=res_ptr
  let mut f = Function::new([(3, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(plan.fn_cirru_parse_list));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(io + FN_RC_DROP));

    f.instruction(&Instruction::I32Const(r_layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::I32Const(r_layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(err_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(err_addr));
    f.instruction(&Instruction::I32Const(err_len));
    f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64Store(mem_f64(EnumLayout::payload_offset(0))));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(36)));
  f.instruction(&Instruction::Call(plan.fn_cirru_node_to_val));
  f.instruction(&Instruction::LocalSet(2));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_RC_DROP));

  f.instruction(&Instruction::I32Const(r_layout.total_bytes));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32Const(r_layout.kind_and_size));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(ok_idx));
  f.instruction(&Instruction::I32Store(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I64ExtendI32U);
  f.instruction(&Instruction::I64Store(mem_f64(EnumLayout::payload_offset(0))));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::End);
  Ok(f)
}
