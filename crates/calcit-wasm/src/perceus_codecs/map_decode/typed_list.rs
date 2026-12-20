//! `TypedList` decoding for homogeneous lists and element refinement.

use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_LIST_HEAP, DESC_LIST_SCALAR, FN_ALLOC, FN_LIST_PREPARE_APPEND, FN_RC_DROP, FN_RC_DUP, PerceusCodegenError,
  classify_ownership, mem_f64, mem_i32, wasm_val_type,
};

use super::super::data_shape::ShapeNode;
use super::super::edn_parse::emit_validate_numeric_refinement;
use super::super::{CodecModulePlan, MapShapeDecoderSpec, emit_box_scalar_for_union_out_box};
use super::MapDecodeLocals;

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_typed_list_node(
  f: &mut Function,
  plan: &CodecModulePlan,
  spec: &MapShapeDecoderSpec,
  node_idx: usize,
  node: &ShapeNode,
  node_ty: &Arc<CalcitTypeAnnotation>,
  elem_ty: &Arc<CalcitTypeAnnotation>,
  env: &CompileEnv<'_>,
  locals: &MapDecodeLocals,
) -> Result<(), PerceusCodegenError> {
  let io = env.import_offset;
  let num_f64 = locals.num_f64;

  if node_idx == spec.graph.root {
    if let ShapeNode::List(elem_node) = node {
      let same_list = env.registry.monomorphized_type_key(node_ty.as_ref(), 0)
        == env.registry.monomorphized_type_key(&CalcitTypeAnnotation::List(elem_ty.clone()), 0);
      if same_list {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Call(io + FN_RC_DUP));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
      } else {
        let out_et = &spec.node_types[*elem_node];
        let in_e_vt = wasm_val_type(elem_ty.as_ref());
        let out_e_vt = wasm_val_type(out_et.as_ref());
        let out_e_heap = classify_ownership(out_et.as_ref()).is_heap_managed() && out_e_vt == ValType::I32;
        let l_desc = if out_e_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let elem_fn = if let Some(vk) = spec.child_val_decoder_key.as_deref() {
          let child_spec = &plan.map_decoders[vk];
          child_spec.node_fn_indices[child_spec.graph.root]
        } else {
          spec.node_fn_indices[*elem_node]
        };

        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(6));
        f.instruction(&Instruction::I32Const((16 << 16) | l_desc));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(12)));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(4));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          match in_e_vt {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
          };
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::Call(elem_fn));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::Call(io + FN_RC_DROP));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          match out_e_vt {
            ValType::F64 => {
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::F64Load(mem_f64(8)));
              f.instruction(&Instruction::LocalSet(num_f64));
            }
            _ => {
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalSet(5));
            }
          }

          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(9));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(l_desc));
          f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
          f.instruction(&Instruction::LocalTee(6));
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          match out_e_vt {
            ValType::F64 => {
              f.instruction(&Instruction::LocalGet(num_f64));
              f.instruction(&Instruction::F64Store(mem_f64(16)));
            }
            _ => {
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::I64ExtendI32U);
              f.instruction(&Instruction::I64Store(mem_f64(16)));
            }
          }

          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(4));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
      }
    } else if let ShapeNode::Union { .. } = node {
      for (m_idx, ck) in &spec.child_union_member_decoders {
        if let Some(child_spec) = plan.map_decoders.get(ck) {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::Call(child_spec.node_fn_indices[child_spec.graph.root]));
          f.instruction(&Instruction::If(BlockType::Empty));
          emit_box_scalar_for_union_out_box(f, io, env.registry, spec.node_types[*m_idx].as_ref(), 1, 6, 7, num_f64)?;
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);
        }
      }
      f.instruction(&Instruction::I32Const(0));
    } else {
      f.instruction(&Instruction::I32Const(0));
    }
  } else {
    // Element conversion from `elem_ty` -> `node_ty`
    let in_vt = wasm_val_type(elem_ty.as_ref());
    let out_vt = wasm_val_type(node_ty.as_ref());
    let input_key = env.registry.monomorphized_type_key(elem_ty.as_ref(), 0);
    let target_key = env.registry.monomorphized_type_key(node_ty.as_ref(), 0);
    let same_type = input_key.is_some() && input_key == target_key;
    if let ShapeNode::Union { members, .. } = node
      && !same_type
    {
      for &m_idx in members {
        if m_idx == spec.graph.root {
          continue;
        }
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Call(spec.node_fn_indices[m_idx]));
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_box_scalar_for_union_out_box(f, io, env.registry, spec.node_types[m_idx].as_ref(), 1, 6, 7, num_f64)?;
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::I32Const(0));
    } else if in_vt == out_vt
      && (same_type
        || (matches!(elem_ty.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
          && matches!(node, ShapeNode::Number | ShapeNode::Numeric(_))))
    {
      match out_vt {
        ValType::F64 => {
          if let ShapeNode::Numeric(kind) = node {
            emit_validate_numeric_refinement(f, *kind, 0);
          }
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::F64Store(mem_f64(8)));
        }
        _ => {
          if classify_ownership(node_ty.as_ref()).is_heap_managed() {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::Call(io + FN_RC_DUP));
          }
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
        }
      }
      f.instruction(&Instruction::I32Const(1));
    } else if let ShapeNode::Union { .. } = node {
      for (m_idx, ck) in &spec.child_union_member_decoders {
        if let Some(child_spec) = plan.map_decoders.get(ck) {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::Call(child_spec.node_fn_indices[child_spec.graph.root]));
          f.instruction(&Instruction::If(BlockType::Empty));
          emit_box_scalar_for_union_out_box(f, io, env.registry, spec.node_types[*m_idx].as_ref(), 1, 6, 7, num_f64)?;
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);
        }
      }
      f.instruction(&Instruction::I32Const(0));
    } else {
      f.instruction(&Instruction::I32Const(0));
    }
  }

  Ok(())
}
