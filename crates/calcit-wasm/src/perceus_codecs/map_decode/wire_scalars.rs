//! Wire (`JsonValue` / `EdnValue`) decoding for scalars, options, lists, and sets.

use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_LIST_HEAP, DESC_LIST_SCALAR, DESC_SET_HEAP, DESC_SET_SCALAR, DESC_SYMBOL, FN_ALLOC, FN_FREE, FN_HAMT_ITER_INIT,
  FN_HAMT_ITER_NEXT, FN_HAMT_SET_CONTAINS, FN_HAMT_SET_INCLUDE, FN_HAMT_VAL_HASH, FN_LIST_PREPARE_APPEND, FN_RC_DROP, FN_RC_DUP,
  FN_STR_FROM_RODATA, PerceusCodegenError, classify_ownership, hamt_slot_mode, mem_f64, mem_i32, mem_i64, wasm_val_type,
};

use super::super::data_shape::ShapeNode;
use super::super::edn_parse::emit_validate_numeric_refinement;
use super::super::plan::option_needs_tagged_some;
use super::super::{MapShapeDecoderSpec, emit_bytes_eq_const};
use super::{MapDecodeLocals, WireVariantIndices};

pub(super) fn emit_wire_scalar_or_seq_node(
  f: &mut Function,
  spec: &MapShapeDecoderSpec,
  node: &ShapeNode,
  node_ty: &Arc<CalcitTypeAnnotation>,
  env: &CompileEnv<'_>,
  variants: WireVariantIndices,
  locals: &MapDecodeLocals,
) -> Result<(), PerceusCodegenError> {
  let io = env.import_offset;
  let num_f64 = locals.num_f64;
  let WireVariantIndices {
    is_jv,
    v_null,
    v_bool,
    v_num,
    v_str,
    v_sym_ev,
    v_tag_ev,
    v_arr,
    v_set_ev,
    ..
  } = variants;

  match node {
    ShapeNode::Nil | ShapeNode::Unit => {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(v_null));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Bool => {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(v_bool));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Number | ShapeNode::Numeric(_) => {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(v_num));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::F64Load(mem_f64(16)));
      f.instruction(&Instruction::LocalSet(num_f64));
      if let ShapeNode::Numeric(kind) = node {
        emit_validate_numeric_refinement(f, *kind, num_f64);
      }
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(num_f64));
      f.instruction(&Instruction::F64Store(mem_f64(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::String => {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(v_str));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(3));
      f.instruction(&Instruction::Call(io + FN_RC_DUP));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Symbol => {
      if is_jv {
        f.instruction(&Instruction::I32Const(0));
      } else {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(v_sym_ev));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalTee(3));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
        f.instruction(&Instruction::LocalTee(3));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(4)));
        f.instruction(&Instruction::I32Const(!0xFFFF));
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Const(DESC_SYMBOL));
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::I32Const(0));
      }
    }
    ShapeNode::Tag => {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(v_str));
      f.instruction(&Instruction::I32Eq);
      if !is_jv {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(v_tag_ev));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
      }
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalTee(3));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(4));
        for (tname, &tid) in &env.registry.tag_ids {
          emit_bytes_eq_const(f, 7, 4, tname.as_bytes());
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Const(tid));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);
        }
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::MapOption { inner, .. } => {
      let opt_layout = env
        .registry
        .lookup_enum_spec(None, node_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing Option layout"))?;
      let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
      let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
      let inner_vt = wasm_val_type(spec.node_types[*inner].as_ref());

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(v_null));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(6));
        f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(none_idx));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
      }
      f.instruction(&Instruction::End);

      if option_needs_tagged_some(&spec.graph, *inner) {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(v_arr));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalTee(3));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalTee(7));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalTee(8));
        f.instruction(&Instruction::I32Const(v_str));
        f.instruction(&Instruction::I32Eq);
        if !is_jv {
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(v_tag_ev));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::I32Or);
        }
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::LocalTee(7));
        f.instruction(&Instruction::I32Const(12));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(8));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(9));
        emit_bytes_eq_const(f, 8, 9, b"some");
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(24)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
      } else {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
      }

      match inner_vt {
        ValType::F64 => {
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::F64Load(mem_f64(8)));
          f.instruction(&Instruction::LocalSet(num_f64));
        }
        _ => {
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(3));
        }
      }

      f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(6));
      f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(some_idx));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(6));
      match inner_vt {
        ValType::F64 => {
          f.instruction(&Instruction::LocalGet(num_f64));
          f.instruction(&Instruction::F64Store(mem_f64(16)));
        }
        _ => {
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
        }
      }
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::List(inner) | ShapeNode::Set(inner) => {
      let is_set = matches!(node, ShapeNode::Set(_));
      let inner_ty = &spec.node_types[*inner];
      let inner_vt = wasm_val_type(inner_ty.as_ref());
      let inner_heap = classify_ownership(inner_ty.as_ref()).is_heap_managed() && inner_vt == ValType::I32;
      let inner_mode = hamt_slot_mode(inner_ty.as_ref());
      let desc_id = match (is_set, inner_heap) {
        (false, false) => DESC_LIST_SCALAR,
        (false, true) => DESC_LIST_HEAP,
        (true, false) => DESC_SET_SCALAR,
        (true, true) => DESC_SET_HEAP,
      };

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(v_arr));
      f.instruction(&Instruction::I32Eq);
      if !is_jv && is_set {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(v_set_ev));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
      }
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(3));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));

      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(6));
      f.instruction(&Instruction::I32Const((16 << 16) | (desc_id & 0xFFFF)));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      if !is_jv && is_set {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(v_set_ev));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::Call(io + FN_HAMT_ITER_INIT));
        f.instruction(&Instruction::Else);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::LocalSet(8));
      }

      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        if !is_jv && is_set {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_set_ev));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
          {
            f.instruction(&Instruction::LocalGet(8));
            f.instruction(&Instruction::Call(io + FN_HAMT_ITER_NEXT));
            f.instruction(&Instruction::LocalTee(7));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::BrIf(2));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Load(mem_i32(0)));
          }
          f.instruction(&Instruction::Else);
          {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(2));
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(3));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load(mem_i32(16)));
          }
          f.instruction(&Instruction::End);
        } else {
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(16)));
        }
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        if !is_jv && is_set {
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::Call(io + FN_FREE));
        }
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        if is_set {
          let push_out_bits = |f: &mut Function| match inner_vt {
            ValType::F64 => {
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I64Load(mem_i64(8)));
            }
            _ => {
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::I64ExtendI32U);
            }
          };
          push_out_bits(f);
          f.instruction(&Instruction::I32Const(inner_mode));
          f.instruction(&Instruction::Call(io + FN_HAMT_VAL_HASH));
          f.instruction(&Instruction::LocalSet(9));

          f.instruction(&Instruction::LocalGet(6));
          push_out_bits(f);
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(inner_mode));
          f.instruction(&Instruction::Call(io + FN_HAMT_SET_CONTAINS));
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            if inner_heap {
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::Call(io + FN_RC_DROP));
            }
            if !is_jv {
              f.instruction(&Instruction::LocalGet(8));
              f.instruction(&Instruction::Call(io + FN_FREE));
            }
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
          }
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(desc_id));
          push_out_bits(f);
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(inner_mode));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Call(io + FN_HAMT_SET_INCLUDE));
          f.instruction(&Instruction::LocalSet(6));
        } else {
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(desc_id));
          f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
          f.instruction(&Instruction::LocalTee(6));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          match inner_vt {
            ValType::F64 => {
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::F64Load(mem_f64(8)));
              f.instruction(&Instruction::F64Store(mem_f64(16)));
            }
            _ => {
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::I64ExtendI32U);
              f.instruction(&Instruction::I64Store(mem_f64(16)));
            }
          }
        }

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(5));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      if !is_jv && is_set {
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::Call(io + FN_FREE));
      }

      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }

    _ => unreachable!(),
  }
  Ok(())
}
