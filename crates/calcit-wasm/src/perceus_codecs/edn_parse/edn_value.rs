//! Dynamic Cirru EDN `EdnValue` parser and entry point.

use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Ieee64, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_LIST_HEAP, DESC_SET_HEAP, FN_ALLOC, FN_LIST_PREPARE_APPEND, FN_MAP_PREPARE_INSERT, FN_MAP_PREPARE_OVERWRITE,
  FN_RC_DROP, PerceusCodegenError, map_desc_id, mem_f64, mem_i32, mem_u8,
};

use super::super::cirru_parse::emit_cirru_load_leaf_ptr_len;
use super::super::string_builder::emit_store_str_header;
use super::super::{CodecModulePlan, emit_bytes_eq_const};
use super::entry::build_cirru_try_entry_wrapper;

/// `$edn_parse_ev_node(arena: i32, node_idx: i32, out_box: i32) -> ok: i32`
pub(in crate::perceus_codecs) fn build_fn_edn_parse_ev_node(
  plan: &CodecModulePlan,
  env: &CompileEnv<'_>,
) -> Result<Function, PerceusCodegenError> {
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

pub(in crate::perceus_codecs) fn build_fn_edn_parse_ev_entry(
  plan: &CodecModulePlan,
  env: &CompileEnv<'_>,
) -> Result<Function, PerceusCodegenError> {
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
