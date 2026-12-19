//! Multi-expression Cirru list parser and `CirruNode` runtime value materialization.

use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_LIST_HEAP, DESC_STRING, EnumLayout, FN_ALLOC, FN_FREE, FN_RC_DROP, FN_STR_FROM_RODATA, FREE_LIST_MAX_BYTES,
  LARGE_BLOCK_SIZE_TAG, PerceusCodegenError, mem_f64, mem_i32, mem_u8,
};

use super::super::{CodecModulePlan, cirru_node_list_type, result_str_err_type};
use super::arena::{emit_cirru_child_address, emit_cirru_load_leaf_ptr_len};

/// `$cirru_parse_list(str_ptr: i32) -> arena_ptr_or_0: i32` (borrows `str_ptr`; caller drops `str_ptr`).
/// Parses 0..N top-level Cirru expressions into an arena whose root list index is stored at `arena + 36`.
pub(in crate::perceus_codecs) fn build_fn_cirru_parse_list(plan: &CodecModulePlan, io: u32) -> Function {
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
pub(in crate::perceus_codecs) fn build_fn_cirru_node_to_val(plan: &CodecModulePlan, io: u32) -> Function {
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
pub(in crate::perceus_codecs) fn build_fn_cirru_parse_list_entry(
  plan: &CodecModulePlan,
  env: &CompileEnv<'_>,
) -> Result<Function, PerceusCodegenError> {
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
