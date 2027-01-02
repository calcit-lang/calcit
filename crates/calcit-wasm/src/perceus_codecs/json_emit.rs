//! JSON stringify and pretty-print formatters.

use std::collections::HashMap;
use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, TypeSection, ValType};

use crate::perceus_codegen::{
  CompileEnv, EnumLayout, FN_FREE, FN_HAMT_COLLECT_ENTRIES, FN_HAMT_ITER_INIT, FN_HAMT_ITER_NEXT, PerceusCodegenError, StructLayout,
  TypeRegistry, extract_applied_type_args, extract_list_elem_type, extract_map_kv_types, extract_set_elem_type, mem_f64, mem_i32,
  mem_u8, unwrap_schema_alias, wasm_val_type,
};

use super::plan::{json_empty_map, json_serializer_key};
use super::string_builder::SB_FAILED_OFFSET;
use super::{CodecModulePlan, JsonSerializeSpec, emit_push_rodata_lit, is_nominal_named};

/// Compare two Perceus `DESC_STRING` pointers lexicographically by UTF-8 bytes: returns `1` if `a < b`, else `0`.
#[allow(clippy::too_many_arguments)]
fn emit_str_lt_inline(f: &mut Function, a_ptr: u32, b_ptr: u32, len_a: u32, len_b: u32, min_len: u32, idx: u32, res: u32) {
  f.instruction(&Instruction::LocalGet(a_ptr));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(len_a));
  f.instruction(&Instruction::LocalGet(b_ptr));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(len_b));
  f.instruction(&Instruction::LocalGet(len_a));
  f.instruction(&Instruction::LocalGet(len_b));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::LocalSet(min_len));

  f.instruction(&Instruction::I32Const(-1));
  f.instruction(&Instruction::LocalSet(res));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(idx));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(idx));
    f.instruction(&Instruction::LocalGet(min_len));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(a_ptr));
    f.instruction(&Instruction::LocalGet(idx));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(12)));

    f.instruction(&Instruction::LocalGet(b_ptr));
    f.instruction(&Instruction::LocalGet(idx));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(12)));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(a_ptr));
      f.instruction(&Instruction::LocalGet(idx));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(12)));
      f.instruction(&Instruction::LocalGet(b_ptr));
      f.instruction(&Instruction::LocalGet(idx));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load8U(mem_u8(12)));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::LocalSet(res));
      f.instruction(&Instruction::Br(2));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(idx));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(idx));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(res));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32LtS);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(len_a));
    f.instruction(&Instruction::LocalGet(len_b));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::LocalSet(res));
  }
  f.instruction(&Instruction::End);
}

/// `$json_fmt_jv(sb: i32, jv_ptr: i32, pretty: i32, depth: i32)`
pub(super) fn build_fn_json_fmt_jv(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let jv_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsonValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &jv_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$json_fmt_jv", "missing JsonValue layout"))?;
  let v_null = layout.resolve_variant_index(&EdnTag::new("null"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_arr = layout.resolve_variant_index(&EdnTag::new("array"), None).unwrap_or(4) as i32;

  // Params: 0=sb, 1=jv, 2=pretty, 3=depth
  // Locals: 4=tag, 5=p, 6=len, 7=i, 8=j, 9=idx_buf, 10=alloc_sz, 11=ka, 12=kb, 13=la, 14=lb, 15=ml, 16=ci, 17=lt, 18=tmp_idx
  let mut f = Function::new([(15, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(4));

  // :null
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_null));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"null");
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // :bool
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_bool));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"true");
    f.instruction(&Instruction::Else);
    emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"false");
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :number
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_num));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Load(mem_f64(16)));
    f.instruction(&Instruction::Call(plan.fn_sb_push_json_f64));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :string
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_str));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :array
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_arr));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'[' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b',' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\n' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(plan.fn_json_fmt_jv));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'\n' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b']' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :object Map<String, JsonValue> — sort indices lexicographically by key for deterministic output!
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(5));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(6));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'{' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // Collect HAMT entry pointers into temporary buffer `9` (pointers at `9 + 8 + i * 4`).
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Call(io + FN_HAMT_COLLECT_ENTRIES));
    f.instruction(&Instruction::LocalSet(9));

    // Selection sort entry pointers by key string (`ep + 0`).
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        // ka = idx_buf[i]->key, kb = idx_buf[j]->key
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::LocalSet(11));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::LocalSet(12));

        // if kb < ka: swap idx_buf[i], idx_buf[j]
        emit_str_lt_inline(&mut f, 12, 11, 13, 14, 15, 16, 17);
        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(18));

          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::I32Store(mem_i32(8)));

          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(18));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
        }
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Emit sorted object entries
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b',' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'\n' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
      f.instruction(&Instruction::End);

      // ep = idx_buf[i]
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalTee(18));

      // key (`ep + 0`)
      f.instruction(&Instruction::I32Load(mem_i32(0)));
      f.instruction(&Instruction::LocalSet(11));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b':' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      // val (`ep + 8`)
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(18));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_json_fmt_jv));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Free temporary entry buffer!
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::Call(io + FN_FREE));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'\n' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'}' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
  f.instruction(&Instruction::End);
  Ok(f)
}

/// `$json_fmt_ev(sb: i32, ev_ptr: i32, pretty: i32, depth: i32)`
pub(super) fn build_fn_json_fmt_ev(plan: &CodecModulePlan, env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let ev_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &ev_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$json_fmt_ev", "missing EdnValue layout"))?;
  let v_nil = layout.resolve_variant_index(&EdnTag::new("nil"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_sym = layout.resolve_variant_index(&EdnTag::new("symbol"), None).unwrap_or(4) as i32;
  let v_tag = layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(5) as i32;
  let v_list = layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(6) as i32;
  let v_set = layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(7) as i32;

  // Params: 0=sb, 1=ev, 2=pretty, 3=depth
  // Locals: 4=tag, 5=p, 6=len, 7=i, 8=j, 9=idx_buf, 10=alloc_sz, 11=ka, 12=kb, 13=la, 14=lb, 15=ml, 16=ci, 17=lt, 18=tmp_idx
  let mut f = Function::new([(15, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(4));

  // :nil
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_nil));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"null");
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // :bool
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_bool));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"true");
    f.instruction(&Instruction::Else);
    emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"false");
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :number
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_num));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Load(mem_f64(16)));
    f.instruction(&Instruction::Call(plan.fn_sb_push_json_f64));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :string | :symbol | :tag
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_str));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_sym));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_tag));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalSet(5));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :list | :set
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_list));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(v_set));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'[' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(v_list));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b',' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b'\n' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(16)));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(plan.fn_json_fmt_ev));

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::Else);
      {
        // :set HAMT iteration
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(io + FN_HAMT_ITER_INIT));
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::Call(io + FN_HAMT_ITER_NEXT));
          f.instruction(&Instruction::LocalTee(18));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b',' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b'\n' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(18));
          f.instruction(&Instruction::I32Load(mem_i32(0)));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(plan.fn_json_fmt_ev));

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(SB_FAILED_OFFSET)));
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::Call(io + FN_FREE));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::Call(io + FN_FREE));
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'\n' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b']' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :map Map<EdnValue, EdnValue> — sort indices lexicographically by unwrapped key string bytes.
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(5));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(6));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'{' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // Collect HAMT entry pointers into `9` (pointers at `9 + 8 + i * 4`).
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::Call(io + FN_HAMT_COLLECT_ENTRIES));
    f.instruction(&Instruction::LocalSet(9));

    let unwrap_ev_key_str = |f: &mut Function, ev_loc: u32, str_out: u32, tag_scratch: u32| {
      f.instruction(&Instruction::LocalGet(ev_loc));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalTee(tag_scratch));
      f.instruction(&Instruction::I32Const(v_str));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::LocalGet(tag_scratch));
      f.instruction(&Instruction::I32Const(v_tag));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::LocalGet(tag_scratch));
      f.instruction(&Instruction::I32Const(v_sym));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(ev_loc));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalSet(str_out));
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(str_out));
      f.instruction(&Instruction::End);
    };

    // Insertion sort entry pointers by unwrapped key bytes
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(18));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::BrIf(1));

        // ka = unwrapped key string of entry pointer `18` (`ep + 0`)
        f.instruction(&Instruction::LocalGet(18));
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::LocalSet(11));
        unwrap_ev_key_str(&mut f, 11, 11, 13);

        // kb = unwrapped key string of entry pointer `idx[j - 1]` (`ep + 0`)
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::LocalSet(12));
        unwrap_ev_key_str(&mut f, 12, 12, 13);

        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::LocalGet(12));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_str_lt_inline(&mut f, 11, 12, 13, 14, 15, 16, 17);
        f.instruction(&Instruction::Else);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(17));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(17));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(18));
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Emit sorted entries
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b',' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'\n' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalTee(18));

      f.instruction(&Instruction::I32Load(mem_i32(0)));
      f.instruction(&Instruction::LocalSet(11));
      unwrap_ev_key_str(&mut f, 11, 11, 13);

      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Store(mem_i32(SB_FAILED_OFFSET)));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_FREE));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b':' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b' ' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(18));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::Call(plan.fn_json_fmt_ev));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(SB_FAILED_OFFSET)));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::Call(io + FN_FREE));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::Call(io + FN_FREE));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(b'\n' as i32));
    f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(b'}' as i32));
  f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
  f.instruction(&Instruction::End);
  Ok(f)
}

fn lookup_json_ser_fn(
  plan: &CodecModulePlan,
  registry: &TypeRegistry,
  ty: &CalcitTypeAnnotation,
  pretty: bool,
) -> Result<u32, PerceusCodegenError> {
  let norm = unwrap_schema_alias(ty).unwrap_or_else(|| Arc::new(ty.clone()));
  let fk = json_serializer_key(registry, norm.as_ref(), pretty)
    .ok_or_else(|| PerceusCodegenError::new("$json_ser", format!("missing key for `{norm:?}`")))?;
  plan
    .json_serializers
    .get(&fk)
    .map(|s| s.fn_idx)
    .ok_or_else(|| PerceusCodegenError::new("$json_ser", format!("missing serializer `{fk}`")))
}

pub(super) fn build_fn_json_serializer(
  plan: &CodecModulePlan,
  spec: &JsonSerializeSpec,
  env: &CompileEnv<'_>,
  _type_sec: &mut TypeSection,
  _sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let ty = spec.ty.as_ref();
  let pretty = spec.pretty;
  // Params: 0=sb(i32), 1=val(vt), 2=depth(i32)
  // Extra locals: 3=i(i32), 4=len(i32), 5=tmp_i32/cursor/buf(i32), 6=ep(i32), 7=tmp_f64(f64),
  // 8..=16=i32 scratch locals for deterministic lexicographical Map key sorting.
  let mut f = Function::new([(4, ValType::I32), (1, ValType::F64), (9, ValType::I32)]);

  if json_empty_map(ty) {
    emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"{}");
    f.instruction(&Instruction::End);
    return Ok(f);
  }

  if is_nominal_named(ty, "JsonValue") {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(i32::from(pretty)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(plan.fn_json_fmt_jv));
    f.instruction(&Instruction::End);
    return Ok(f);
  }
  if is_nominal_named(ty, "EdnValue") {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(i32::from(pretty)));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::Call(plan.fn_json_fmt_ev));
    f.instruction(&Instruction::End);
    return Ok(f);
  }

  match ty {
    CalcitTypeAnnotation::Never => {
      f.instruction(&Instruction::Unreachable);
    }
    CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Unit => {
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"null");
    }
    CalcitTypeAnnotation::Bool => {
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"true");
      f.instruction(&Instruction::Else);
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"false");
      f.instruction(&Instruction::End);
    }
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::Call(plan.fn_sb_push_json_f64));
    }
    CalcitTypeAnnotation::String => {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
    }
    CalcitTypeAnnotation::Tag => {
      let mut open = 0usize;
      for (tname, &tid) in &env.registry.tag_ids {
        let (addr, len) = env.registry.lookup_string(tname.as_bytes());
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(tid));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        open += 1;
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(addr));
        f.instruction(&Instruction::I32Const(len));
        f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
        f.instruction(&Instruction::Else);
      }
      emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"\"\"");
      for _ in 0..open {
        f.instruction(&Instruction::End);
      }
    }
    _ if extract_list_elem_type(ty).is_some() || extract_set_elem_type(ty).is_some() => {
      let is_set = extract_list_elem_type(ty).is_none() && extract_set_elem_type(ty).is_some();
      let elem_ty = extract_list_elem_type(ty).or_else(|| extract_set_elem_type(ty)).unwrap();
      let elem_vt = wasm_val_type(elem_ty.as_ref());
      let elem_fn = lookup_json_ser_fn(plan, env.registry, elem_ty.as_ref(), pretty)?;

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'[' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        if is_set {
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::Call(io + FN_HAMT_ITER_INIT));
          f.instruction(&Instruction::LocalSet(5));
        }
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          if is_set {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::Call(io + FN_HAMT_ITER_NEXT));
            f.instruction(&Instruction::LocalTee(6));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::BrIf(1));
          } else {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));
          }

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b',' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::End);

          if pretty {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b'\n' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
          }

          f.instruction(&Instruction::LocalGet(0));
          if is_set {
            f.instruction(&Instruction::LocalGet(6));
            match elem_vt {
              ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(0))),
              _ => f.instruction(&Instruction::I32Load(mem_i32(0))),
            };
          } else {
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(3));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            match elem_vt {
              ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
              _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
            };
          }
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(elem_fn));

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        if is_set {
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::Call(io + FN_FREE));
        }

        if pretty {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b'\n' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
        }
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b']' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    }
    CalcitTypeAnnotation::Tuple(slots) => {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'[' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      for (i, slot_ty) in slots.iter().enumerate() {
        if i > 0 {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b',' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        }
        if pretty {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b'\n' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
        }
        let s_fn = lookup_json_ser_fn(plan, env.registry, slot_ty.as_ref(), pretty)?;
        let s_vt = wasm_val_type(slot_ty.as_ref());
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        match s_vt {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16 + (i as u64) * 8))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16 + (i as u64) * 8))),
        };
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::Call(s_fn));
      }
      if pretty && !slots.is_empty() {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'\n' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
      }
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b']' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    }
    _ if extract_map_kv_types(ty).is_some() => {
      let (kt, vt) = extract_map_kv_types(ty).unwrap();
      let kt_norm = unwrap_schema_alias(kt.as_ref()).unwrap_or_else(|| kt.clone());
      let k_vt = wasm_val_type(kt_norm.as_ref());
      let v_vt = wasm_val_type(vt.as_ref());
      let k_fn = lookup_json_ser_fn(plan, env.registry, kt_norm.as_ref(), false)?;
      let v_fn = lookup_json_ser_fn(plan, env.registry, vt.as_ref(), pretty)?;
      let sort_tag = matches!(kt_norm.as_ref(), CalcitTypeAnnotation::Tag);
      let sort_str = matches!(kt_norm.as_ref(), CalcitTypeAnnotation::String);
      let sortable = sort_tag || sort_str;

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'{' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        if sortable {
          // Collect HAMT entry pointers into temporary buffer `5` (pointers at `5 + 8 + i * 4`)
          // and insertion-sort lexicographically by Tag name or String UTF-8 bytes.
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::Call(io + FN_HAMT_COLLECT_ENTRIES));
          f.instruction(&Instruction::LocalSet(5));

          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            // cur_ep = idx_buf[i]
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(6));

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalSet(8)); // j = i

            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(8));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::BrIf(1));

              // prev_ep = idx_buf[j - 1]
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(8));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Sub);
              f.instruction(&Instruction::I32Const(2));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalSet(9));

              if sort_tag {
                f.instruction(&Instruction::LocalGet(9));
                f.instruction(&Instruction::I32Load(mem_i32(0)));
                f.instruction(&Instruction::LocalSet(10)); // tid_a

                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Load(mem_i32(0)));
                f.instruction(&Instruction::LocalSet(11)); // tid_b

                f.instruction(&Instruction::I32Const(i32::MAX));
                f.instruction(&Instruction::LocalSet(12)); // rank_a
                f.instruction(&Instruction::I32Const(i32::MAX));
                f.instruction(&Instruction::LocalSet(13)); // rank_b
                for (rank, &tid) in env.registry.tag_ids.values().enumerate() {
                  f.instruction(&Instruction::I32Const(rank as i32));
                  f.instruction(&Instruction::LocalGet(12));
                  f.instruction(&Instruction::LocalGet(10));
                  f.instruction(&Instruction::I32Const(tid));
                  f.instruction(&Instruction::I32Eq);
                  f.instruction(&Instruction::Select);
                  f.instruction(&Instruction::LocalSet(12));

                  f.instruction(&Instruction::I32Const(rank as i32));
                  f.instruction(&Instruction::LocalGet(13));
                  f.instruction(&Instruction::LocalGet(11));
                  f.instruction(&Instruction::I32Const(tid));
                  f.instruction(&Instruction::I32Eq);
                  f.instruction(&Instruction::Select);
                  f.instruction(&Instruction::LocalSet(13));
                }
                f.instruction(&Instruction::LocalGet(12));
                f.instruction(&Instruction::LocalGet(13));
                f.instruction(&Instruction::I32GtS);
                f.instruction(&Instruction::LocalSet(16));
              } else {
                f.instruction(&Instruction::LocalGet(9));
                f.instruction(&Instruction::I32Load(mem_i32(0)));
                f.instruction(&Instruction::LocalSet(10)); // str_a

                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Load(mem_i32(0)));
                f.instruction(&Instruction::LocalSet(11)); // str_b

                emit_str_lt_inline(&mut f, 11, 10, 12, 13, 14, 15, 16);
              }

              f.instruction(&Instruction::LocalGet(16));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::BrIf(1));

              // idx_buf[j] = prev_ep
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(8));
              f.instruction(&Instruction::I32Const(2));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalGet(9));
              f.instruction(&Instruction::I32Store(mem_i32(8)));

              f.instruction(&Instruction::LocalGet(8));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Sub);
              f.instruction(&Instruction::LocalSet(8));
              f.instruction(&Instruction::Br(0));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);

            // idx_buf[j] = cur_ep
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(8));
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Store(mem_i32(8)));

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);
        } else {
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::Call(io + FN_HAMT_ITER_INIT));
          f.instruction(&Instruction::LocalSet(5));
        }

        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          if sortable {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(6));
          } else {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::Call(io + FN_HAMT_ITER_NEXT));
            f.instruction(&Instruction::LocalTee(6));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::BrIf(1));
          }

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32GtU);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b',' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::End);

          if pretty {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b'\n' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
          }

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(6));
          match k_vt {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(0))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(0))),
          };
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Call(k_fn));

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b':' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          if pretty {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b' ' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(6));
          match v_vt {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(8))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(8))),
          };
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(v_fn));

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(io + FN_FREE));

        if pretty {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b'\n' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
        }
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(b'}' as i32));
      f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
    }
    _ => {
      if let Some(tmpl) = env.registry.resolve_struct_template(None, ty) {
        let applied = extract_applied_type_args(ty);
        let mut bindings = HashMap::new();
        for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
          bindings.insert(g.clone(), a.clone());
        }
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'{' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
        for (i, field) in tmpl.fields.iter().enumerate() {
          if i > 0 {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b',' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }
          if pretty {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b'\n' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
          }
          let (k_addr, k_len) = env.registry.lookup_string(field.tag.ref_str().as_bytes());
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(k_addr));
          f.instruction(&Instruction::I32Const(k_len));
          f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b':' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          if pretty {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b' ' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }

          let fty = if bindings.is_empty() {
            field.ty.clone()
          } else {
            field.ty.substitute_type_vars(&bindings)
          };
          let f_fn = lookup_json_ser_fn(plan, env.registry, fty.as_ref(), pretty)?;
          let f_vt = wasm_val_type(fty.as_ref());
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(1));
          match f_vt {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(StructLayout::nominal_field_offset(i)))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(StructLayout::nominal_field_offset(i)))),
          };
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::Call(f_fn));
        }
        if pretty && !tmpl.fields.is_empty() {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(b'\n' as i32));
          f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::Call(plan.fn_sb_push_indent));
        }
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Const(b'}' as i32));
        f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
      } else if let Some(tmpl) = env.registry.resolve_enum_template(None, ty) {
        let applied = extract_applied_type_args(ty);
        let mut bindings = HashMap::new();
        for (g, a) in tmpl.generics.iter().zip(applied.iter()) {
          bindings.insert(g.clone(), a.clone());
        }
        let is_opt = ty.is_option_type();
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(5));

        let mut open = 0usize;
        for (v_idx, v) in tmpl.variants.iter().enumerate() {
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(v_idx as i32));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          open += 1;

          if is_opt && v.tag.ref_str() == "none" {
            emit_push_rodata_lit(&mut f, env.registry, plan.fn_sb_push_bytes, 0, b"null");
          } else if is_opt && v.tag.ref_str() == "some" && v.payload_types.len() == 1 {
            let sub = if bindings.is_empty() {
              v.payload_types[0].clone()
            } else {
              v.payload_types[0].substitute_type_vars(&bindings)
            };
            let p_fn = lookup_json_ser_fn(plan, env.registry, sub.as_ref(), pretty)?;
            let p_vt = wasm_val_type(sub.as_ref());
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(1));
            match p_vt {
              ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
              _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
            };
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::Call(p_fn));
          } else if v.payload_types.is_empty() {
            let (va, vl) = env.registry.lookup_string(v.tag.ref_str().as_bytes());
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(va));
            f.instruction(&Instruction::I32Const(vl));
            f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
          } else {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b'[' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
            let (va, vl) = env.registry.lookup_string(v.tag.ref_str().as_bytes());
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(va));
            f.instruction(&Instruction::I32Const(vl));
            f.instruction(&Instruction::Call(plan.fn_sb_push_json_str));
            for (pi, pt) in v.payload_types.iter().enumerate() {
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Const(b',' as i32));
              f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
              let sub = if bindings.is_empty() {
                pt.clone()
              } else {
                pt.substitute_type_vars(&bindings)
              };
              let p_fn = lookup_json_ser_fn(plan, env.registry, sub.as_ref(), pretty)?;
              let p_vt = wasm_val_type(sub.as_ref());
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::LocalGet(1));
              match p_vt {
                ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(EnumLayout::payload_offset(pi)))),
                _ => f.instruction(&Instruction::I32Load(mem_i32(EnumLayout::payload_offset(pi)))),
              };
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::Call(p_fn));
            }
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Const(b']' as i32));
            f.instruction(&Instruction::Call(plan.fn_sb_push_u8));
          }
          f.instruction(&Instruction::Else);
        }
        f.instruction(&Instruction::Unreachable);
        for _ in 0..open {
          f.instruction(&Instruction::End);
        }
      } else {
        return Err(PerceusCodegenError::new(
          "$json_ser",
          format!("unsupported JSON serialization type `{ty:?}`"),
        ));
      }
    }
  }

  f.instruction(&Instruction::End);
  Ok(f)
}
