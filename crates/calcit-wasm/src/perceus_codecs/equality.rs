//! Recursive borrowed equality for `JsonValue` and `EdnValue`.

use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, FN_FREE, FN_HAMT_ITER_INIT, FN_HAMT_ITER_NEXT, FN_HAMT_MAP_EQ, FN_HAMT_MAP_GET, FN_HAMT_SET_EQ, FN_STR_EQ_BORROW,
  HAMT_MODE_STR, PerceusCodegenError, mem_f64, mem_i32, mem_i64,
};

pub(super) fn build_fn_json_eq(env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let fn_self = env.codecs.fn_json_eq;
  let jv_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/JsonValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &jv_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$json_eq", "missing JsonValue layout"))?;
  let v_null = layout.resolve_variant_index(&EdnTag::new("null"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_arr = layout.resolve_variant_index(&EdnTag::new("array"), None).unwrap_or(4) as i32;
  let v_obj = layout.resolve_variant_index(&EdnTag::new("object"), None).unwrap_or(5) as i32;

  // Param 0: a, Param 1: b
  // Locals: 2=tag, 3=pa, 4=pb, 5=len, 6=i, 7=j, 8=ka, 9=found
  let mut f = Function::new([(8, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_null));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_bool));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_num));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Load(mem_f64(16)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Load(mem_f64(16)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_str));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::Call(io + FN_STR_EQ_BORROW));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_arr));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));

      f.instruction(&Instruction::Call(fn_self));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // v_obj: Map<String, JsonValue> (HAMT DESC_MAP_HH)
  let _ = v_obj;
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(5));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::Call(io + FN_HAMT_ITER_INIT));
  f.instruction(&Instruction::LocalSet(6));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::Call(io + FN_HAMT_ITER_NEXT));
    f.instruction(&Instruction::LocalTee(7));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    // Probe `pb` (`local 4`) for `ea.key` (`ea + 0`, `hash` at `ea + 16`).
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I64Load(mem_i64(0)));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::I32Const(HAMT_MODE_STR));
    f.instruction(&Instruction::Call(io + FN_HAMT_MAP_GET));
    f.instruction(&Instruction::LocalTee(8));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::Call(io + FN_FREE));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::Call(fn_self));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::Call(io + FN_FREE));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::Call(io + FN_FREE));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::End);
  Ok(f)
}

pub(super) fn build_fn_edn_eq(env: &CompileEnv<'_>) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let fn_self = env.codecs.fn_edn_eq;
  let ev_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(Vec::new()));
  let layout = env
    .registry
    .lookup_enum_spec(None, &ev_ty, None)
    .ok_or_else(|| PerceusCodegenError::new("$edn_eq", "missing EdnValue layout"))?;
  let v_nil = layout.resolve_variant_index(&EdnTag::new("nil"), None).unwrap_or(0) as i32;
  let v_bool = layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
  let v_num = layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
  let v_str = layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
  let v_sym = layout.resolve_variant_index(&EdnTag::new("symbol"), None).unwrap_or(4) as i32;
  let v_tag = layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(5) as i32;
  let v_list = layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(6) as i32;
  let v_set = layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(7) as i32;

  // Param 0: a, Param 1: b; Locals: 2=tag, 3=pa, 4=pb, 5=len, 6=i, 7=j, 8=ka, 9=found
  let mut f = Function::new([(8, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_nil));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_bool));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_num));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Load(mem_f64(16)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Load(mem_f64(16)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  for sv in [v_str, v_sym, v_tag] {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(sv));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::Call(io + FN_STR_EQ_BORROW));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  }

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_list));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalTee(5));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(6));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));

      f.instruction(&Instruction::Call(fn_self));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(6));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :set Set<EdnValue> (HAMT DESC_SET_HEAP)
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(v_set));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Load(mem_i32(16)));
    f.instruction(&Instruction::Call(io + FN_HAMT_SET_EQ));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // :map Map<EdnValue, EdnValue> (HAMT DESC_MAP_HH)
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::Call(io + FN_HAMT_MAP_EQ));
  f.instruction(&Instruction::End);
  Ok(f)
}
