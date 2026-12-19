//! Cirru parser arena allocation, child slice growth, and node address helpers.

use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{FN_ALLOC, FN_FREE, mem_i32};

use super::super::string_builder::emit_store_str_header;
use super::super::{CodecModulePlan, emit_bytes_eq_const};

pub(in crate::perceus_codecs) fn build_fn_cirru_alloc_node(io: u32) -> Function {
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
pub(in crate::perceus_codecs) fn build_fn_cirru_push_child(io: u32) -> Function {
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

/// Append a fully parsed form, splicing comma lists into their enclosing list.
pub(in crate::perceus_codecs) fn build_fn_cirru_append_form(plan: &CodecModulePlan) -> Function {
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
pub(in crate::perceus_codecs) fn build_fn_cirru_free_arena(plan: &CodecModulePlan, io: u32) -> Function {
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

// Helpers for inspecting Cirru AST arena nodes inside WASM functions:
pub(in crate::perceus_codecs) fn emit_cirru_load_leaf_ptr_len(
  f: &mut Function,
  arena: u32,
  node_idx: u32,
  slot: u32,
  is_leaf: u32,
  ptr: u32,
  len: u32,
) {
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

pub(in crate::perceus_codecs) fn emit_cirru_child_address(f: &mut Function, arena: u32, start: u32, index: u32, skip_head: bool) {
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
