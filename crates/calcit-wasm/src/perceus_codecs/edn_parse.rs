//! Cirru EDN `EdnValue` parser and monomorphized `DataShape` EDN decoders.

use std::collections::HashMap;
use std::sync::Arc;

use calcit_core::calcit::{CalcitNumericRefinement, CalcitTypeAnnotation};
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Ieee64, Instruction, TypeSection, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_BUFFER, DESC_LIST_HEAP, DESC_LIST_SCALAR, DESC_SET_HEAP, DESC_SET_SCALAR, EnumLayout, FN_ALLOC,
  FN_DISPATCH_EQ_BORROW, FN_FREE, FN_LIST_PREPARE_APPEND, FN_MAP_PREPARE_INSERT, FN_MAP_PREPARE_OVERWRITE, FN_RC_DROP,
  FN_STR_FROM_RODATA, FREE_LIST_MAX_BYTES, LARGE_BLOCK_SIZE_TAG, MIN_ALLOC_BYTES, PerceusCodegenError, classify_ownership,
  compute_header_size_tag, map_desc_id, mem_f64, mem_i32, mem_u8, wasm_val_type,
};

use super::cirru_parse::{emit_cirru_child_address, emit_cirru_load_leaf_ptr_len};
use super::data_shape::ShapeNode;
use super::json_parse::emit_parse_hex_digits;
use super::string_builder::emit_store_str_header;
use super::{CodecModulePlan, EdnShapeDecoderSpec, emit_bytes_eq_const, emit_push_rodata_lit, is_nominal_named, result_str_err_type};

/// `$edn_parse_ev_node(arena: i32, node_idx: i32, out_box: i32) -> ok: i32`
pub(super) fn build_fn_edn_parse_ev_node(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let ev_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &ev_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$edn_parse_ev_node", "missing EdnValue layout"))?;
  let v_nil = layout.resolve_variant_index(&EdnTag::new("nil"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_sym = layout.resolve_variant_index(&EdnTag::new("symbol"), None).unwrap_or(4) as i32;
  let v_tag = layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(5) as i32;
  let v_list = layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(6) as i32;
  let v_set = layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(7) as i32;
  let v_map = layout.resolve_variant_index(&EdnTag::new("map"), None).unwrap_or(8) as i32;

  // Params: 0=arena, 1=node_idx, 2=out_box
  // Locals: 3=slot, 4=is_leaf, 5=ptr, 6=len, 7=ev, 8=s_ptr, 9=coll, 10=c_start, 11=c_count, 12=i, 13=child_idx, 14=kv_k, 15=kv_v, 16=pair_slot, 17=j, 18=found
  let mut f = Function::new([(16, ValType::I32)]);

  emit_cirru_load_leaf_ptr_len(&mut f, 0, 1, 3, 4, 5, 6);

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // nil
    emit_bytes_eq_const(&mut f, 5, 6, b"nil");
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(v_nil));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    // true / false
    for (lit, bval) in [(b"true".as_slice(), 1), (b"false".as_slice(), 0)] {
      emit_bytes_eq_const(&mut f, 5, 6, lit);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(7));
      f.instruction(&Instruction::I32Const(layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(v_bool));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(bval));
      f.instruction(&Instruction::I32Store(mem_i32(16)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
    }

    // |string, :tag, 'symbol
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      for (prefix, v_idx, min_len) in [(b'|', v_str, 1), (b':', v_tag, 2), (b'\'', v_sym, 2)] {
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Load8U(mem_u8(0)));
        f.instruction(&Instruction::I32Const(prefix as i32));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(min_len));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          // Copy `(ptr + 1, len - 1)` into fresh `DESC_STRING`
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::LocalTee(12));
          f.instruction(&Instruction::I32Const(19));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Const(-8));
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::LocalTee(13));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalSet(8));
          emit_store_str_header(&mut f, 8, 13, 12);

          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(12));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::I32Const(layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(7));
          f.instruction(&Instruction::I32Const(layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(v_idx));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Store(mem_i32(16)));

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);
      }
    }
    f.instruction(&Instruction::End);

    // EdnValue admits finite numbers only. Typed Number may also hold IEEE specials.
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::Call(plan.fn_parse_edn_number));
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::F64Load(mem_f64(16)));
      f.instruction(&Instruction::F64Abs);
      f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
      f.instruction(&Instruction::F64Lt);
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Const(layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(7));
      f.instruction(&Instruction::I32Const(layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(v_num));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::F64Load(mem_f64(16)));
      f.instruction(&Instruction::F64Store(mem_f64(16)));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // List node: inspect head leaf `children[c_start]`
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(10));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(11));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(20)));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::I32Const(2));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(13));

  emit_cirru_load_leaf_ptr_len(&mut f, 0, 13, 16, 4, 5, 6);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // `[]` -> :list
  emit_bytes_eq_const(&mut f, 5, 6, b"[]");
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(9));
    f.instruction(&Instruction::I32Const((16 << 16) | DESC_LIST_HEAP));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(13));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(13));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(plan.fn_edn_parse_ev_node));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(14));

      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(17));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
      f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
      f.instruction(&Instruction::LocalTee(9));
      f.instruction(&Instruction::LocalGet(17));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::I32Store(mem_i32(16)));

      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(12));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(v_list));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // `#{}` -> :set
  emit_bytes_eq_const(&mut f, 5, 6, b"#{}");
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(9));
    f.instruction(&Instruction::I32Const((16 << 16) | DESC_SET_HEAP));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(13));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(13));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(plan.fn_edn_parse_ev_node));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(14));

      // Deduplicate in set `9`
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(18));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(17));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::Call(plan.fn_edn_eq));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::LocalSet(18));
        f.instruction(&Instruction::Br(2));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(17));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(18));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(17));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
      f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
      f.instruction(&Instruction::LocalTee(9));
      f.instruction(&Instruction::LocalGet(17));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::I32Store(mem_i32(16)));
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(12));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(v_set));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // `{}` -> :map
  emit_bytes_eq_const(&mut f, 5, 6, b"{}");
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    let m_desc = map_desc_id(true, true);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(9));
    f.instruction(&Instruction::I32Const((16 << 16) | (m_desc & 0xFFFF)));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(10));
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(13));

      // Pair must be a 2-element list `(k v)`
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(13));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalTee(16));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::LocalGet(16));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Decode k
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(16));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(plan.fn_edn_parse_ev_node));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(14));

      // Decode v
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(16));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(plan.fn_edn_parse_ev_node));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(14));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_RC_DROP));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(15));

      // Find/insert in map `9`
      f.instruction(&Instruction::I32Const(-1));
      f.instruction(&Instruction::LocalSet(18));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(17));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::Call(plan.fn_edn_eq));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::LocalSet(18));
        f.instruction(&Instruction::Br(2));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(17));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(18));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GeS);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(18));
        f.instruction(&Instruction::I32Const(m_desc));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_OVERWRITE));
        f.instruction(&Instruction::LocalTee(9));
        f.instruction(&Instruction::LocalGet(18));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(17));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Store(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::LocalGet(15));
        f.instruction(&Instruction::I32Store(mem_i32(24)));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(17));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(m_desc));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
        f.instruction(&Instruction::LocalTee(9));
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(17));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Store(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::LocalGet(15));
        f.instruction(&Instruction::I32Store(mem_i32(24)));
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(12));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Const(layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(v_map));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::End);
  Ok(f)
}

pub(super) fn build_fn_edn_parse_ev_entry(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let ev_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
    Arc::from("calcit.core/EdnValue"),
    Arc::new(Vec::new()),
  ));
  build_cirru_try_entry_wrapper(
    plan,
    env,
    &ev_ty,
    plan.fn_edn_parse_ev_node,
    b"invalid Cirru EDN syntax",
    b"invalid Cirru EDN syntax",
  )
}

fn build_cirru_try_entry_wrapper(
  plan: &CodecModulePlan,
  env: &CompileEnv<'_>,
  ok_ty: &Arc<CalcitTypeAnnotation>,
  root_decode_fn: u32,
  syntax_err_lit: &[u8],
  shape_err_lit: &[u8],
) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let res_ty = result_str_err_type(ok_ty.clone());
  let r_layout = env
    .registry
    .lookup_enum_spec(None, res_ty.as_ref(), None)
    .ok_or_else(|| PerceusCodegenError::new("$edn_entry", format!("missing Result layout for `{ok_ty:?}`")))?;
  let ok_idx = r_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
  let err_idx = r_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
  let ok_vt = wasm_val_type(ok_ty.as_ref());
  let (syn_addr, syn_len) = env.registry.lookup_string(syntax_err_lit);
  let (shp_addr, shp_len) = env.registry.lookup_string(shape_err_lit);

  // Param 0: str_ptr; Locals: 1=arena, 2=out_box, 3=ok, 4=res_ptr, 5=val_i32, 6=sb, 7=plen, 8=idx_v, 9=div, 10=started, 11=val_f64
  let mut f = Function::new([(10, ValType::I32), (1, ValType::F64)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(plan.fn_cirru_parse));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(io + FN_RC_DROP));

    f.instruction(&Instruction::I32Const(r_layout.total_bytes));
    f.instruction(&Instruction::Call(io + FN_ALLOC));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::I32Const(r_layout.kind_and_size));
    f.instruction(&Instruction::I32Store(mem_i32(4)));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(err_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(syn_addr));
    f.instruction(&Instruction::I32Const(syn_len));
    f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Allocate 96-byte out_box: +8..+16 = decoded value, +16..+24 = number/f64 scratch slot,
  // +24 = err_path_len, +28..+88 = up to 15 reversed list indices.
  f.instruction(&Instruction::I32Const(96));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::I32Const(96 << 16));
  f.instruction(&Instruction::I32Store(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(24)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(36)));
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::Call(root_decode_fn));
  f.instruction(&Instruction::LocalSet(3));

  match ok_vt {
    ValType::F64 => {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::F64Load(mem_f64(8)));
      f.instruction(&Instruction::LocalSet(11));
    }
    _ => {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(5));
    }
  }

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(plan.fn_cirru_free_arena));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_RC_DROP));

  f.instruction(&Instruction::I32Const(r_layout.total_bytes));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::I32Const(r_layout.kind_and_size));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(io + FN_FREE));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(ok_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(4));
    match ok_vt {
      ValType::F64 => {
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::F64Store(mem_f64(16)));
      }
      _ => {
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Store(mem_i32(16)));
      }
    }
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(err_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    if plan.uses_sb {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(24)));
      f.instruction(&Instruction::LocalTee(7));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtS);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::Call(plan.fn_sb_new));
        f.instruction(&Instruction::LocalSet(6));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(shp_addr));
        f.instruction(&Instruction::I32Const(shp_len));
        f.instruction(&Instruction::Call(plan.fn_sb_push_bytes));
        emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 6, b" at ");
        // Iterate reversed path indices from `plen - 1` down to `0` and push `[<n>]`.
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::BrIf(1));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::LocalSet(7));

          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(b'[' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(28)));
          f.instruction(&Instruction::LocalSet(8));

          // Decimal u32 formatting into `sb` (`local 6`).
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(b'0' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Else);
          f.instruction(&Instruction::I32Const(1_000_000_000));
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(10));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::BrIf(1));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32DivU);
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::LocalSet(10));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32DivU);
          f.instruction(&Instruction::I32Const(b'0' as i32));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32RemU);
          f.instruction(&Instruction::LocalSet(8));
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(10));
          f.instruction(&Instruction::I32DivU);
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::Br(0));
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(b']' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::Call(plan.fn_sb_finish));
        f.instruction(&Instruction::I32Store(mem_i32(16)));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Const(shp_addr));
        f.instruction(&Instruction::I32Const(shp_len));
        f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
        f.instruction(&Instruction::I32Store(mem_i32(16)));
      }
      f.instruction(&Instruction::End);
    } else {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(shp_addr));
      f.instruction(&Instruction::I32Const(shp_len));
      f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
      f.instruction(&Instruction::I32Store(mem_i32(16)));
    }
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(io + FN_FREE));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::End);
  Ok(f)
}

pub(super) fn emit_validate_numeric_refinement(f: &mut Function, kind: CalcitNumericRefinement, value: u32) {
  use CalcitNumericRefinement::*;
  let (min, max) = match kind {
    Int8 => (-128.0, 127.0),
    UInt8 => (0.0, 255.0),
    Int16 => (-32_768.0, 32_767.0),
    UInt16 => (0.0, 65_535.0),
    Int32 => (-2_147_483_648.0, 2_147_483_647.0),
    UInt32 => (0.0, 4_294_967_295.0),
    Int64 => (-9_007_199_254_740_991.0, 9_007_199_254_740_991.0),
    UInt64 => (0.0, 9_007_199_254_740_991.0),
    Char => (0.0, 1_114_111.0),
    Float64 => return,
    Float32 => {
      f.instruction(&Instruction::LocalGet(value));
      f.instruction(&Instruction::LocalGet(value));
      f.instruction(&Instruction::F32DemoteF64);
      f.instruction(&Instruction::F64PromoteF32);
      f.instruction(&Instruction::F64Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      return;
    }
  };
  f.instruction(&Instruction::LocalGet(value));
  f.instruction(&Instruction::LocalGet(value));
  f.instruction(&Instruction::F64Trunc);
  f.instruction(&Instruction::F64Ne);
  f.instruction(&Instruction::LocalGet(value));
  f.instruction(&Instruction::F64Const(Ieee64::from(min)));
  f.instruction(&Instruction::F64Lt);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::LocalGet(value));
  f.instruction(&Instruction::F64Const(Ieee64::from(max)));
  f.instruction(&Instruction::F64Gt);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  if kind == Char {
    f.instruction(&Instruction::LocalGet(value));
    f.instruction(&Instruction::I32TruncF64U);
    f.instruction(&Instruction::I32Const(-0x800));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Const(0xD800));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  }
}

pub(super) fn build_fn_edn_decode_entry(
  plan: &CodecModulePlan,
  spec: &EdnShapeDecoderSpec,
  env: &CompileEnv<'_>,
) -> Result<Function, PerceusCodegenError> {
  let _ = &spec.shape_json;
  let root_ty = &spec.node_types[spec.graph.root];
  let root_fn = spec.node_fn_indices[spec.graph.root];
  let validation_err: &[u8] = match &spec.graph.nodes[spec.graph.root] {
    ShapeNode::Enum { .. } => b"E_WASM_TARGET: Cirru EDN enum type, variant, or payload does not match the requested type",
    ShapeNode::Struct { .. } => b"E_WASM_TARGET: Cirru EDN struct type or fields do not match the requested type",
    _ => b"Cirru EDN failed DataShape validation",
  };
  build_cirru_try_entry_wrapper(plan, env, root_ty, root_fn, b"invalid Cirru EDN syntax", validation_err)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_reject_decoded_key_collision(
  f: &mut Function,
  import_offset: u32,
  map: u32,
  index: u32,
  key: u32,
  val_type: ValType,
  key_owned: bool,
) {
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(index));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::LocalGet(map));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::BrIf(1));
  f.instruction(&Instruction::LocalGet(map));
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Add);
  if val_type == ValType::F64 {
    f.instruction(&Instruction::F64Load(mem_f64(16)));
    f.instruction(&Instruction::LocalGet(key));
    f.instruction(&Instruction::F64Eq);
  } else {
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(key));
    f.instruction(&if key_owned {
      Instruction::Call(import_offset + FN_DISPATCH_EQ_BORROW)
    } else {
      Instruction::I32Eq
    });
  }
  f.instruction(&Instruction::If(BlockType::Empty));
  if key_owned {
    f.instruction(&Instruction::LocalGet(key));
    f.instruction(&Instruction::Call(import_offset + FN_RC_DROP));
  }
  f.instruction(&Instruction::LocalGet(map));
  f.instruction(&Instruction::Call(import_offset + FN_RC_DROP));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::LocalGet(index));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(index));
  f.instruction(&Instruction::Br(0));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
}

pub(super) fn build_fn_edn_decode_node(
  plan: &CodecModulePlan,
  spec: &EdnShapeDecoderSpec,
  node_idx: usize,
  env: &CompileEnv<'_>,
  _type_sec: &mut TypeSection,
  _sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let node = &spec.graph.nodes[node_idx];
  let node_ty = &spec.node_types[node_idx];

  // Params: 0=arena, 1=ast_idx, 2=out_box
  // Fixed scratch locals:
  // 3=slot, 4=is_leaf, 5=ptr, 6=len, 7=c_start, 8=c_count, 9=i, 10=child_ast,
  // 11=coll_or_obj, 12=tmp1, 13=tmp2, 14=pair_slot, 15=matched
  // Additional dynamic i32 locals for struct fields / tuple slots / enum payloads start at 16 (`3 + 13`)!
  let mut extra_i32 = 13u32;
  let mut extra_f64 = 1u32;
  let dyn_base = 16u32;
  let field_slot_count = match node {
    ShapeNode::Struct { fields, .. } => fields.len(),
    ShapeNode::Tuple(slots) => slots.len(),
    ShapeNode::Enum { variants, .. } => variants.iter().map(|(_, ps)| ps.len()).max().unwrap_or(0),
    ShapeNode::Map { .. } => 2,
    _ => 0,
  };
  // Allocate `(seen_i32, val_i32, val_f64)` per field/slot:
  extra_i32 += (field_slot_count as u32) * 2;
  extra_f64 += field_slot_count as u32;
  let num_f64 = 3 + extra_i32;
  let seen_local = |k: usize| -> u32 { dyn_base + (k as u32) * 2 };
  let val_i32_local = |k: usize| -> u32 { dyn_base + (k as u32) * 2 + 1 };
  let val_f64_local = |k: usize| -> u32 { 3 + extra_i32 + 1 + (k as u32) };

  let mut f = Function::new([(extra_i32, ValType::I32), (extra_f64, ValType::F64)]);

  if is_nominal_named(node_ty.as_ref(), "EdnValue") && plan.uses_edn_value_parse {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(plan.fn_edn_parse_ev_node));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  }

  emit_cirru_load_leaf_ptr_len(&mut f, 0, 1, 3, 4, 5, 6);

  match node {
    ShapeNode::Ref(inner) => {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
      f.instruction(&Instruction::End);
      return Ok(f);
    }
    ShapeNode::Nil | ShapeNode::Unit => {
      let lit = if matches!(node, ShapeNode::Nil) {
        b"nil".as_slice()
      } else {
        b"&unit".as_slice()
      };
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_bytes_eq_const(&mut f, 5, 6, lit);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Bool => {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_bytes_eq_const(&mut f, 5, 6, b"true");
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      emit_bytes_eq_const(&mut f, 5, 6, b"false");
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Number | ShapeNode::Numeric(_) => {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_parse_edn_number));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::F64Load(mem_f64(16)));
      f.instruction(&Instruction::LocalSet(num_f64));

      if let ShapeNode::Numeric(kind) = node {
        // Reject non-zero decimal fractions (without exponent) before f64 rounding can erase them
        // on large integers such as `9007199254740990.5`.
        if !matches!(kind, CalcitNumericRefinement::Float32 | CalcitNumericRefinement::Float64) {
          // local 9 = idx, local 10 = seen_dot (0/1), local 11 = byte
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(10));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load8U(mem_u8(0)));
            f.instruction(&Instruction::LocalTee(11));
            // Stop check on exponent ('e' or 'E')
            f.instruction(&Instruction::I32Const(b'e' as i32));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::LocalGet(11));
            f.instruction(&Instruction::I32Const(b'E' as i32));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::I32Or);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(10));
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              // Inside fractional part: any digit '1'..='9' means non-integer value -> return 0
              f.instruction(&Instruction::LocalGet(11));
              f.instruction(&Instruction::I32Const(b'1' as i32));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::LocalGet(11));
              f.instruction(&Instruction::I32Const(b'9' as i32));
              f.instruction(&Instruction::I32LeU);
              f.instruction(&Instruction::I32And);
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);
            }
            f.instruction(&Instruction::Else);
            {
              f.instruction(&Instruction::LocalGet(11));
              f.instruction(&Instruction::I32Const(b'.' as i32));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::LocalSet(10));
              f.instruction(&Instruction::End);
            }
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(9));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);
        }
        emit_validate_numeric_refinement(&mut f, *kind, num_f64);
      }

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(num_f64));
      f.instruction(&Instruction::F64Store(mem_f64(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::String | ShapeNode::Symbol => {
      let prefix = if matches!(node, ShapeNode::String) { b'|' } else { b'\'' };
      let min_len = if matches!(node, ShapeNode::String) { 1 } else { 2 };
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(min_len));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(prefix as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalTee(12));
      f.instruction(&Instruction::I32Const(19));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(-8));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::LocalTee(13));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalSet(11));
      emit_store_str_header(&mut f, 11, 13, 12);

      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::Tag => {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Load8U(mem_u8(0)));
      f.instruction(&Instruction::I32Const(b':' as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      for (tname, &tid) in &env.registry.tag_ids {
        let full = format!(":{tname}");
        emit_bytes_eq_const(&mut f, 5, 6, full.as_bytes());
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(tid));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
      }
      // A runtime spelling without a module ID cannot preserve Tag equality.
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Buffer => {
      // EDN buffers are written as `buf` followed by two-digit hexadecimal bytes.
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
      emit_bytes_eq_const(&mut f, 5, 6, b"buf");
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalTee(12));
      f.instruction(&Instruction::I32Const(19));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(-8));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::LocalTee(13));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalSet(11));

      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::LocalGet(13));
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
      f.instruction(&Instruction::LocalGet(13));
      f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::Select);
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Const(DESC_BUFFER & 0xFFFF));
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::LocalSet(9));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(10));
        emit_parse_hex_digits(&mut f, 5, 6, 10, 12, 13, 14, 15, 2);
        f.instruction(&Instruction::LocalGet(15));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I32Store8(mem_u8(11)));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::MapOption { inner, .. } => {
      let opt_layout = env
        .registry
        .lookup_enum_spec(None, node_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$edn_dec", "missing Option layout"))?;
      let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
      let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
      let inner_vt = wasm_val_type(spec.node_types[*inner].as_ref());

      // `nil` leaf -> Option::None
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        emit_bytes_eq_const(&mut f, 5, 6, b"nil");
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(11));
        f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(none_idx));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);

      // Explicit `(%:: :Option :none)` / `(%:: 'Option :none)` or `(%:: :Option :some <inner>)`
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalTee(8));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          // Child 0 == `%::`
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(20)));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(10));
          emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            emit_bytes_eq_const(&mut f, 5, 6, b"%::");
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              // Child 1 == `:Option` / `'Option` / `:calcit.core/Option` / `'calcit.core/Option`
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Load(mem_i32(20)));
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::I32Const(2));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalSet(10));
              emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
              f.instruction(&Instruction::LocalGet(4));
              f.instruction(&Instruction::If(BlockType::Empty));
              {
                emit_bytes_eq_const(&mut f, 5, 6, b":Option");
                emit_bytes_eq_const(&mut f, 5, 6, b"'Option");
                f.instruction(&Instruction::I32Or);
                emit_bytes_eq_const(&mut f, 5, 6, b":calcit.core/Option");
                f.instruction(&Instruction::I32Or);
                emit_bytes_eq_const(&mut f, 5, 6, b"'calcit.core/Option");
                f.instruction(&Instruction::I32Or);
                f.instruction(&Instruction::If(BlockType::Empty));
                {
                  // Child 2 == `:none` / `'none` or `:some` / `'some`
                  f.instruction(&Instruction::LocalGet(0));
                  f.instruction(&Instruction::I32Load(mem_i32(20)));
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(2));
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Const(2));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalSet(10));
                  emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
                  f.instruction(&Instruction::LocalGet(4));
                  f.instruction(&Instruction::I32Eqz);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Return);
                  f.instruction(&Instruction::End);

                  emit_bytes_eq_const(&mut f, 5, 6, b":none");
                  emit_bytes_eq_const(&mut f, 5, 6, b"'none");
                  f.instruction(&Instruction::I32Or);
                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::I32Const(3));
                  f.instruction(&Instruction::I32Eq);
                  f.instruction(&Instruction::I32And);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  {
                    f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
                    f.instruction(&Instruction::Call(io + FN_ALLOC));
                    f.instruction(&Instruction::LocalTee(11));
                    f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
                    f.instruction(&Instruction::I32Store(mem_i32(4)));
                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::I32Const(none_idx));
                    f.instruction(&Instruction::I32Store(mem_i32(8)));
                    f.instruction(&Instruction::LocalGet(2));
                    f.instruction(&Instruction::LocalGet(11));
                    f.instruction(&Instruction::I32Store(mem_i32(8)));
                    f.instruction(&Instruction::I32Const(1));
                    f.instruction(&Instruction::Return);
                  }
                  f.instruction(&Instruction::End);

                  emit_bytes_eq_const(&mut f, 5, 6, b":some");
                  emit_bytes_eq_const(&mut f, 5, 6, b"'some");
                  f.instruction(&Instruction::I32Or);
                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Eq);
                  f.instruction(&Instruction::I32And);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  {
                    // Decode child 3 as `inner` and fall through to wrap in `Option::Some`.
                    f.instruction(&Instruction::LocalGet(0));
                    f.instruction(&Instruction::I32Load(mem_i32(20)));
                    f.instruction(&Instruction::LocalGet(7));
                    f.instruction(&Instruction::I32Const(3));
                    f.instruction(&Instruction::I32Add);
                    f.instruction(&Instruction::I32Const(2));
                    f.instruction(&Instruction::I32Shl);
                    f.instruction(&Instruction::I32Add);
                    f.instruction(&Instruction::I32Load(mem_i32(8)));
                    f.instruction(&Instruction::LocalSet(1));
                  }
                  f.instruction(&Instruction::Else);
                  {
                    f.instruction(&Instruction::I32Const(0));
                    f.instruction(&Instruction::Return);
                  }
                  f.instruction(&Instruction::End);
                }
                f.instruction(&Instruction::End);
              }
              f.instruction(&Instruction::End);
            }
            f.instruction(&Instruction::End);
          }
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);

      // Else decode as `inner` and wrap in `Option::Some`!
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      match inner_vt {
        ValType::F64 => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::F64Load(mem_f64(8)));
          f.instruction(&Instruction::LocalSet(num_f64));
        }
        _ => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(12));
        }
      }

      f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(some_idx));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(11));
      match inner_vt {
        ValType::F64 => {
          f.instruction(&Instruction::LocalGet(num_f64));
          f.instruction(&Instruction::F64Store(mem_f64(16)));
        }
        _ => {
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
        }
      }
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::List(inner) | ShapeNode::Set(inner) => {
      let is_set = matches!(node, ShapeNode::Set(_));
      let nominal_set = is_set && spec.graph.contains_record(*inner);
      let head_lit = if is_set { b"#{}".as_slice() } else { b"[]".as_slice() };
      let inner_ty = &spec.node_types[*inner];
      let inner_vt = wasm_val_type(inner_ty.as_ref());
      let inner_heap = classify_ownership(inner_ty.as_ref()).is_heap_managed() && inner_vt == ValType::I32;
      let desc_id = match (is_set, inner_heap) {
        (false, false) => DESC_LIST_SCALAR,
        (false, true) => DESC_LIST_HEAP,
        (true, false) => DESC_SET_SCALAR,
        (true, true) => DESC_SET_HEAP,
      };

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(4097));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      emit_bytes_eq_const(&mut f, 5, 6, head_lit);
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const((16 << 16) | (desc_id & 0xFFFF)));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::LocalSet(9));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        if !is_set {
          // Record failing element index (`local 9 - 1`) in out_box error path stack (`local 2`, offset 24/28).
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Load(mem_i32(24)));
          f.instruction(&Instruction::LocalTee(12));
          f.instruction(&Instruction::I32Const(15));
          f.instruction(&Instruction::I32LtS);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::I32Store(mem_i32(28)));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Store(mem_i32(24)));
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(13));
        if is_set {
          // Plain repeated members are removed by the source EDN set.
          // Distinct record forms that collide after decoding are shape errors.
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(12));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(15));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::LocalGet(13));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          match inner_vt {
            ValType::F64 => {
              f.instruction(&Instruction::F64Load(mem_f64(16)));
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::F64Load(mem_f64(8)));
              f.instruction(&Instruction::F64Eq);
            }
            _ => {
              f.instruction(&Instruction::I32Load(mem_i32(16)));
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              if inner_heap {
                f.instruction(&Instruction::Call(io + FN_DISPATCH_EQ_BORROW));
              } else {
                f.instruction(&Instruction::I32Eq);
              }
            }
          }
          f.instruction(&Instruction::LocalTee(15));
          f.instruction(&Instruction::BrIf(1));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(12));
          f.instruction(&Instruction::Br(0));
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(15));
          f.instruction(&Instruction::If(BlockType::Empty));
          if inner_heap {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
          }
          if nominal_set {
            f.instruction(&Instruction::LocalGet(0));
            emit_cirru_child_address(&mut f, 0, 7, 12, true);
            f.instruction(&Instruction::I32Load(mem_i32(0)));
            f.instruction(&Instruction::LocalGet(10));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::Call(plan.fn_cirru_same_form));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(11));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);
          }
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::Br(1));
          f.instruction(&Instruction::End);
        }
        if nominal_set {
          // Compact already processed source members in place so their AST
          // indices stay aligned with the decoded set entries.
          emit_cirru_child_address(&mut f, 0, 7, 13, true);
          f.instruction(&Instruction::LocalGet(10));
          f.instruction(&Instruction::I32Store(mem_i32(0)));
        }
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(desc_id));
        f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
        f.instruction(&Instruction::LocalTee(11));
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        match inner_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::F64Load(mem_f64(8)));
            f.instruction(&Instruction::F64Store(mem_f64(16)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
          }
        }

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::Tuple(slots) => {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::I32Const((1 + slots.len()) as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      emit_bytes_eq_const(&mut f, 5, 6, b"[]");
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      for (si, &snode) in slots.iter().enumerate() {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const((1 + si) as i32));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(spec.node_fn_indices[snode]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        for prev in 0..si {
          let pty = &spec.node_types[slots[prev]];
          if classify_ownership(pty.as_ref()).is_heap_managed() && wasm_val_type(pty.as_ref()) == ValType::I32 {
            f.instruction(&Instruction::LocalGet(val_i32_local(prev)));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
          }
        }
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        match wasm_val_type(spec.node_types[snode].as_ref()) {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::F64Load(mem_f64(8)));
            f.instruction(&Instruction::LocalSet(val_f64_local(si)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(val_i32_local(si)));
          }
        }
      }

      let (total_bytes, kind_and_size) = if let Some(s_layout) = env.registry.lookup_struct_spec(None, node_ty.as_ref(), None) {
        (s_layout.total_bytes, s_layout.kind_and_size)
      } else {
        let any_heap = slots
          .iter()
          .any(|&sn| classify_ownership(spec.node_types[sn].as_ref()).is_heap_managed());
        let desc = if any_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let tb = (16 + (slots.len() as i32) * 8).max(MIN_ALLOC_BYTES);
        let ks = (compute_header_size_tag(tb) << 16) | (desc & 0xFFFF);
        (tb, ks)
      };

      f.instruction(&Instruction::I32Const(total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const(kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(slots.len() as i32));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(slots.len() as i32));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      for (si, &snode) in slots.iter().enumerate() {
        f.instruction(&Instruction::LocalGet(11));
        match wasm_val_type(spec.node_types[snode].as_ref()) {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(val_f64_local(si)));
            f.instruction(&Instruction::F64Store(mem_f64(16 + (si as u64) * 8)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(val_i32_local(si)));
            f.instruction(&Instruction::I32Store(mem_i32(16 + (si as u64) * 8)));
          }
        }
      }
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::Map { key, value } => {
      let kt = &spec.node_types[*key];
      let vt = &spec.node_types[*value];
      let k_vt = wasm_val_type(kt.as_ref());
      let v_vt = wasm_val_type(vt.as_ref());
      let k_heap = classify_ownership(kt.as_ref()).is_heap_managed() && k_vt == ValType::I32;
      let v_heap = classify_ownership(vt.as_ref()).is_heap_managed() && v_vt == ValType::I32;
      let m_desc = map_desc_id(k_heap, v_heap);

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(2049));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      emit_bytes_eq_const(&mut f, 5, 6, b"{}");
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const((16 << 16) | (m_desc & 0xFFFF)));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::LocalSet(9));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(10));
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
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        for local in [0, 7, 8, 9, 2] {
          f.instruction(&Instruction::LocalGet(local));
        }
        f.instruction(&Instruction::Call(plan.fn_cirru_has_later_key));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(1));
        f.instruction(&Instruction::End);

        // Decode key
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(spec.node_fn_indices[*key]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        match k_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::F64Load(mem_f64(8)));
            f.instruction(&Instruction::LocalSet(num_f64));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(12));
          }
        }

        let key_local = if k_vt == ValType::F64 { num_f64 } else { 12 };
        emit_reject_decoded_key_collision(&mut f, io, 11, 13, key_local, k_vt, k_heap);

        // Decode val
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(spec.node_fn_indices[*value]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        if k_heap {
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::Call(io + FN_RC_DROP));
        }
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(13));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(m_desc));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
        f.instruction(&Instruction::LocalTee(11));
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(13));
        match k_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(num_f64));
            f.instruction(&Instruction::F64Store(mem_f64(16)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
          }
        }
        f.instruction(&Instruction::LocalGet(13));
        match v_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::F64Load(mem_f64(8)));
            f.instruction(&Instruction::F64Store(mem_f64(24)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::I32Store(mem_i32(24)));
          }
        }

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::Struct { id, name, fields } => {
      let s_layout = env
        .registry
        .lookup_struct_spec(None, node_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$edn_dec", format!("missing struct layout for `{name}`")))?;

      let emit_cleanup_seen_fields = |f: &mut Function| {
        for (fi, (_, fnode)) in fields.iter().enumerate() {
          let fty = &spec.node_types[*fnode];
          if classify_ownership(fty.as_ref()).is_heap_managed() && wasm_val_type(fty.as_ref()) == ValType::I32 {
            f.instruction(&Instruction::LocalGet(seen_local(fi)));
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(val_i32_local(fi)));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
            f.instruction(&Instruction::End);
          }
        }
      };

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Head leaf must be `%{}` (pairs start at child 2, child 1 must match `'Name` / `:Name`);
      // plain `{}` maps are rejected for nominal structs in Cirru EDN decoding.
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      emit_bytes_eq_const(&mut f, 5, 6, b"%{}");
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Validate struct name tag at child 1 (`'Name`, `:Name`, `'ns/Name`, `:ns/Name`)
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      let mut allowed_names = vec![format!("'{name}"), format!(":{name}")];
      if !id.is_empty() && id != name {
        allowed_names.push(format!("'{id}"));
        allowed_names.push(format!(":{id}"));
      }
      f.instruction(&Instruction::I32Const(0));
      for an in &allowed_names {
        emit_bytes_eq_const(&mut f, 5, 6, an.as_bytes());
        f.instruction(&Instruction::I32Or);
      }
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::LocalSet(9));

      for fi in 0..fields.len() {
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(seen_local(fi)));
      }

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        // Each entry must be a 2-element list `(:field val)`
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(10));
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
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_cleanup_seen_fields(&mut f);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // Load field key leaf (`children[pair.start]`)
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(12));
        emit_cirru_load_leaf_ptr_len(&mut f, 0, 12, 13, 4, 5, 6);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_cleanup_seen_fields(&mut f);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // Load field value AST idx (`children[pair.start + 1]`)
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(13));

        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(15));
        for (fi, (fname, fnode)) in fields.iter().enumerate() {
          let k_colon = format!(":{fname}");
          let k_pipe = format!("|{fname}");
          emit_bytes_eq_const(&mut f, 5, 6, k_colon.as_bytes());
          emit_bytes_eq_const(&mut f, 5, 6, k_pipe.as_bytes());
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            let fty = &spec.node_types[*fnode];
            let fvt = wasm_val_type(fty.as_ref());
            let fheap = classify_ownership(fty.as_ref()).is_heap_managed() && fvt == ValType::I32;
            if fheap {
              f.instruction(&Instruction::LocalGet(seen_local(fi)));
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::LocalGet(val_i32_local(fi)));
              f.instruction(&Instruction::Call(io + FN_RC_DROP));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::LocalSet(seen_local(fi)));
              f.instruction(&Instruction::End);
            }

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::Call(spec.node_fn_indices[*fnode]));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            emit_cleanup_seen_fields(&mut f);
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            match fvt {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::F64Load(mem_f64(8)));
                f.instruction(&Instruction::LocalSet(val_f64_local(fi)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(val_i32_local(fi)));
              }
            }
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::LocalSet(seen_local(fi)));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::LocalSet(15));
          }
          f.instruction(&Instruction::End);
        }

        // Closed struct validation: reject unknown fields!
        f.instruction(&Instruction::LocalGet(15));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_cleanup_seen_fields(&mut f);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      // Verify all required fields are present (or default `MapOption` / `Option` fields to `None`)
      for (fi, (_, fnode)) in fields.iter().enumerate() {
        let fty = &spec.node_types[*fnode];
        f.instruction(&Instruction::LocalGet(seen_local(fi)));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        if matches!(spec.graph.nodes[*fnode], ShapeNode::MapOption { .. }) || fty.is_option_type() {
          let opt_layout = env
            .registry
            .lookup_enum_spec(None, fty.as_ref(), None)
            .ok_or_else(|| PerceusCodegenError::new("$edn_dec", "missing Option field layout"))?;
          let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
          f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(12));
          f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(none_idx));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::LocalSet(val_i32_local(fi)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::LocalSet(seen_local(fi)));
        } else {
          emit_cleanup_seen_fields(&mut f);
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);
      }

      // Allocate Perceus struct and store all fields
      f.instruction(&Instruction::I32Const(s_layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const(s_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));

      for (fi, (fname, fnode)) in fields.iter().enumerate() {
        let layout_idx = s_layout
          .resolve_field_index(&EdnTag::new(fname.as_str()), None)
          .ok_or_else(|| PerceusCodegenError::new("$edn_dec", format!("unknown struct field `{fname}`")))?;
        let offset = s_layout.field_offset(layout_idx);
        f.instruction(&Instruction::LocalGet(11));
        match wasm_val_type(spec.node_types[*fnode].as_ref()) {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(val_f64_local(fi)));
            f.instruction(&Instruction::F64Store(mem_f64(offset)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(val_i32_local(fi)));
            f.instruction(&Instruction::I32Store(mem_i32(offset)));
          }
        }
      }

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::Enum { id, name, variants } => {
      let e_layout = env
        .registry
        .lookup_enum_spec(None, node_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$edn_dec", format!("missing enum layout for `{name}`")))?;

      // Also accept `nil` for `Option`
      if node_ty.is_option_type()
        && let Some(none_idx) = e_layout.resolve_variant_index(&EdnTag::new("none"), None)
      {
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_bytes_eq_const(&mut f, 5, 6, b"nil");
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(e_layout.total_bytes));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(11));
        f.instruction(&Instruction::I32Const(e_layout.kind_and_size));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(none_idx as i32));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
      }

      // Expect `(%:: 'EnumName 'variant p0 ...)`
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Child 0 == `%::`
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      emit_bytes_eq_const(&mut f, 5, 6, b"%::");
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Child 1 == `'EnumName` or `:EnumName`
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      let mut allowed_names = vec![format!("'{name}"), format!(":{name}")];
      if !id.is_empty() && id != name {
        allowed_names.push(format!("'{id}"));
        allowed_names.push(format!(":{id}"));
      }
      f.instruction(&Instruction::I32Const(0));
      for an in &allowed_names {
        emit_bytes_eq_const(&mut f, 5, 6, an.as_bytes());
        f.instruction(&Instruction::I32Or);
      }
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Child 2 == `'variant` or `:variant`
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(&mut f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      for (vname, payloads) in variants {
        let v_idx = e_layout
          .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
          .ok_or_else(|| PerceusCodegenError::new("$edn_dec", format!("unknown enum variant `{vname}`")))?;
        let q_var = format!("'{vname}");
        let c_var = format!(":{vname}");
        emit_bytes_eq_const(&mut f, 5, 6, q_var.as_bytes());
        emit_bytes_eq_const(&mut f, 5, 6, c_var.as_bytes());
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const((3 + payloads.len()) as i32));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          for (pi, &pnode) in payloads.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(20)));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const((3 + pi) as i32));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(13));

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::Call(spec.node_fn_indices[pnode]));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            for prev in 0..pi {
              let pty = &spec.node_types[payloads[prev]];
              if classify_ownership(pty.as_ref()).is_heap_managed() && wasm_val_type(pty.as_ref()) == ValType::I32 {
                f.instruction(&Instruction::LocalGet(val_i32_local(prev)));
                f.instruction(&Instruction::Call(io + FN_RC_DROP));
              }
            }
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            match wasm_val_type(spec.node_types[pnode].as_ref()) {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::F64Load(mem_f64(8)));
                f.instruction(&Instruction::LocalSet(val_f64_local(pi)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(val_i32_local(pi)));
              }
            }
          }

          f.instruction(&Instruction::I32Const(e_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(11));
          f.instruction(&Instruction::I32Const(e_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(v_idx as i32));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          for (pi, &pnode) in payloads.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(11));
            match wasm_val_type(spec.node_types[pnode].as_ref()) {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(val_f64_local(pi)));
                f.instruction(&Instruction::F64Store(mem_f64(EnumLayout::payload_offset(pi))));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(val_i32_local(pi)));
                f.instruction(&Instruction::I32Store(mem_i32(EnumLayout::payload_offset(pi))));
              }
            }
          }
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Dynamic | ShapeNode::Union { .. } => {
      f.instruction(&Instruction::I32Const(0));
    }
  }

  f.instruction(&Instruction::End);
  Ok(f)
}
