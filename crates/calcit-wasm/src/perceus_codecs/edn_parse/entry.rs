//! Cirru EDN try-entry wrappers, numeric refinement validation, and map key collision checks.

use std::sync::Arc;

use calcit_core::calcit::{CalcitNumericRefinement, CalcitTypeAnnotation};
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Ieee64, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, FN_ALLOC, FN_DISPATCH_EQ_BORROW, FN_FREE, FN_RC_DROP, FN_STR_FROM_RODATA, PerceusCodegenError, mem_f64, mem_i32,
  wasm_val_type,
};

use super::super::data_shape::ShapeNode;
use super::super::{CodecModulePlan, EdnShapeDecoderSpec, emit_push_rodata_lit, result_str_err_type};

pub(in crate::perceus_codecs) fn build_cirru_try_entry_wrapper(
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

pub(in crate::perceus_codecs) fn emit_validate_numeric_refinement(f: &mut Function, kind: CalcitNumericRefinement, value: u32) {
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

pub(in crate::perceus_codecs) fn build_fn_edn_decode_entry(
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
pub(in crate::perceus_codecs) fn emit_reject_decoded_key_collision(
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
