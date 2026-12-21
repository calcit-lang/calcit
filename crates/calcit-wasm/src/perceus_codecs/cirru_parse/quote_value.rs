//! `CirruQuote` (`DESC_CIRRU_QUOTE`) materialization from Cirru parser arena and
//! conversion to `List<CirruNode>`.

use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_CIRRU_QUOTE, DESC_LIST_HEAP, EnumLayout, FN_ALLOC, FN_RC_DROP, FN_RC_DUP, FN_STR_FROM_RODATA, FREE_LIST_MAX_BYTES,
  LARGE_BLOCK_SIZE_TAG, PerceusCodegenError, mem_f64, mem_i32,
};

use super::super::{CodecModulePlan, result_str_err_type};
use super::arena::{emit_cirru_child_address, emit_cirru_load_leaf_ptr_len};

/// `$cirru_node_to_quote(arena: i32, node_idx: i32) -> quote_ptr: i32`
/// Converts an arena node recursively into a Perceus `DESC_CIRRU_QUOTE` tree.
pub(in crate::perceus_codecs) fn build_fn_cirru_node_to_quote(plan: &CodecModulePlan, io: u32) -> Function {
  // Params: 0=arena, 1=node_idx
  // Locals: 2=slot, 3=is_leaf, 4=ptr_or_start, 5=len_or_count, 6=total_bytes, 7=dst_quote, 8=idx, 9=child_val
  let mut f = Function::new([(8, ValType::I32)]);

  emit_cirru_load_leaf_ptr_len(&mut f, 0, 1, 2, 3, 4, 5);
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // Leaf: allocate 16-byte DESC_CIRRU_QUOTE [rc @ 0][16<<16 | DESC_CIRRU_QUOTE @ 4][kind=0 @ 8][str_ptr @ 12]
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
    f.instruction(&Instruction::LocalSet(9));

    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const((16 << 16) | DESC_CIRRU_QUOTE));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Store(mem_i32(12)));
    f.instruction(&Instruction::LocalGet(7));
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

  // Allocate DESC_CIRRU_QUOTE list: total_bytes = 16 + (count << 3)
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(6));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(7));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(DESC_CIRRU_QUOTE));
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::I32Const(1));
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
    f.instruction(&Instruction::Call(plan.fn_cirru_node_to_quote));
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

/// `$cirru_parse_quote_entry(str_ptr: i32) -> Result<CirruQuote, String>: i32` (consumes `str_ptr`).
pub(in crate::perceus_codecs) fn build_fn_cirru_parse_quote_entry(
  plan: &CodecModulePlan,
  env: &CompileEnv<'_>,
) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let quote_ty = Arc::new(CalcitTypeAnnotation::CirruQuote);
  let res_ty = result_str_err_type(quote_ty);
  let r_layout = env
    .registry
    .lookup_enum_spec(None, res_ty.as_ref(), None)
    .ok_or_else(|| PerceusCodegenError::new("$cirru_parse_quote_entry", "missing Result<CirruQuote, String> layout"))?;
  let ok_idx = r_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
  let err_idx = r_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
  let (err_addr, err_len) = env.registry.lookup_string(b"parse-cirru failed: invalid Cirru syntax");

  // Param 0: str_ptr; Locals: 1=arena, 2=quote_ptr, 3=res_ptr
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
  f.instruction(&Instruction::Call(plan.fn_cirru_node_to_quote));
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

/// `$cirru_quote_to_val(quote_ptr: i32) -> val_ptr: i32` (borrows `quote_ptr`).
/// Converts a `DESC_CIRRU_QUOTE` recursively into a `CirruNode` (`DESC_STRING` for leaf,
/// `DESC_LIST_HEAP` of `CirruNode` for list).
pub(in crate::perceus_codecs) fn build_fn_cirru_quote_to_val(plan: &CodecModulePlan, io: u32) -> Function {
  // Param 0: quote_ptr
  // Locals: 1=count, 2=total_bytes, 3=dst_list, 4=idx, 5=child_val
  let mut f = Function::new([(5, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(12)));
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::Call(io + FN_RC_DUP));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(1));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Store(mem_i32(8)));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(4));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::Call(plan.fn_cirru_quote_to_val));
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I64ExtendI32U);
    f.instruction(&Instruction::I64Store(mem_f64(16)));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::End);
  f
}
