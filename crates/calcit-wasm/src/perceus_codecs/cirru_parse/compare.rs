//! Cirru AST form equality and duplicate-key scan helpers.

use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{mem_f64, mem_i32, mem_u8};

use super::arena::{emit_cirru_child_address, emit_cirru_load_leaf_ptr_len};

pub(in crate::perceus_codecs) fn build_fn_cirru_same_form(recurse: u32, parse_number: u32) -> Function {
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
pub(in crate::perceus_codecs) fn build_fn_cirru_has_later_key(same_form: u32) -> Function {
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
