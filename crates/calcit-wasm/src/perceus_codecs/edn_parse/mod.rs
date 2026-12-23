//! Cirru EDN `EdnValue` parser and monomorphized `DataShape` EDN decoders.

mod decode_collections;
mod decode_nominals;
mod decode_scalars;
mod edn_value;
mod entry;

use std::collections::HashMap;
use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use wasm_encoder::{BlockType, Function, Instruction, TypeSection, ValType};

use crate::perceus_codegen::{CompileEnv, PerceusCodegenError, mem_i32};

use super::cirru_parse::emit_cirru_load_leaf_ptr_len;
use super::data_shape::ShapeNode;
use super::{CodecModulePlan, EdnShapeDecoderSpec, emit_box_scalar_for_union_out_box, emit_bytes_eq_const, is_nominal_named};

pub(super) use edn_value::{build_fn_edn_parse_ev_entry, build_fn_edn_parse_ev_node};
pub(super) use entry::{build_fn_edn_decode_entry, emit_reject_decoded_key_collision, emit_validate_numeric_refinement};

pub(super) struct EdnDecodeNodeCtx<'a> {
  pub(super) plan: &'a CodecModulePlan,
  pub(super) spec: &'a EdnShapeDecoderSpec,
  pub(super) node_ty: &'a Arc<CalcitTypeAnnotation>,
  pub(super) env: &'a CompileEnv<'a>,
  pub(super) io: u32,
  pub(super) extra_i32: u32,
  pub(super) num_f64: u32,
}

impl EdnDecodeNodeCtx<'_> {
  pub(super) fn seen_local(&self, k: usize) -> u32 {
    16 + (k as u32) * 2
  }

  pub(super) fn val_i32_local(&self, k: usize) -> u32 {
    16 + (k as u32) * 2 + 1
  }

  pub(super) fn val_f64_local(&self, k: usize) -> u32 {
    3 + self.extra_i32 + 1 + (k as u32)
  }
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

  let ctx = EdnDecodeNodeCtx {
    plan,
    spec,
    node_ty,
    env,
    io,
    extra_i32,
    num_f64,
  };

  match node {
    ShapeNode::Ref(inner) => {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
      f.instruction(&Instruction::End);
      return Ok(f);
    }
    ShapeNode::Nil
    | ShapeNode::Unit
    | ShapeNode::Bool
    | ShapeNode::Number
    | ShapeNode::Numeric(_)
    | ShapeNode::String
    | ShapeNode::Symbol
    | ShapeNode::Tag
    | ShapeNode::Buffer
    | ShapeNode::CirruQuote
    | ShapeNode::MapOption { .. } => {
      decode_scalars::emit_decode_scalar_or_option(&mut f, &ctx, node)?;
    }
    ShapeNode::List(_) | ShapeNode::Set(_) | ShapeNode::Tuple(_) | ShapeNode::Map { .. } => {
      decode_collections::emit_decode_collection(&mut f, &ctx, node)?;
    }
    ShapeNode::Struct { .. } | ShapeNode::Enum { .. } => {
      decode_nominals::emit_decode_nominal(&mut f, &ctx, node)?;
    }
    ShapeNode::Union { members, .. } => {
      // Classify input head in local 15 (`0` = other/leaf, `1` = `%{}`, `2` = `%::`)
      // so exact-kind union members are tried before schema-directed fallbacks
      // (`{}` -> Struct, `:tag` / `::` / `[] :tag` -> Enum, raw/nil -> Option),
      // matching Native and JS union dispatch.
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(15));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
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
            emit_bytes_eq_const(&mut f, 5, 6, b"%{}");
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::LocalSet(15));
            f.instruction(&Instruction::Else);
            emit_bytes_eq_const(&mut f, 5, 6, b"%::");
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::LocalSet(15));
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);
          }
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);

      let unwrap_shape = |mut idx: usize| -> (usize, &ShapeNode) {
        for _ in 0..16 {
          match &spec.graph.nodes[idx] {
            ShapeNode::Ref(inner) => idx = *inner,
            other => return (idx, other),
          }
        }
        (idx, &spec.graph.nodes[idx])
      };

      // Pass 1: exact runtime-kind matches.
      for &m_idx in members {
        let (target_idx, target_node) = unwrap_shape(m_idx);
        let req_head = match target_node {
          ShapeNode::Struct { .. } => Some(1i32),
          ShapeNode::Enum { .. } if !is_nominal_named(spec.node_types[target_idx].as_ref(), "EdnValue") => Some(2i32),
          ShapeNode::MapOption { .. } => Some(2i32),
          _ => None,
        };
        if let Some(code) = req_head {
          f.instruction(&Instruction::LocalGet(15));
          f.instruction(&Instruction::I32Const(code));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
        }
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(spec.node_fn_indices[m_idx]));
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_box_scalar_for_union_out_box(&mut f, io, env.registry, spec.node_types[m_idx].as_ref(), 2, 11, 12, num_f64)?;
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        if req_head.is_some() {
          f.instruction(&Instruction::End);
        }
      }

      // Pass 2: schema-directed fallbacks (`Struct`, non-`EdnValue` `Enum`, `MapOption`).
      for &m_idx in members {
        let (target_idx, target_node) = unwrap_shape(m_idx);
        let skip_head = match target_node {
          ShapeNode::Struct { .. } => Some(1i32),
          ShapeNode::Enum { .. } if !is_nominal_named(spec.node_types[target_idx].as_ref(), "EdnValue") => Some(2i32),
          ShapeNode::MapOption { .. } => Some(2i32),
          _ => None,
        };
        let Some(code) = skip_head else {
          continue;
        };
        f.instruction(&Instruction::LocalGet(15));
        f.instruction(&Instruction::I32Const(code));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(spec.node_fn_indices[m_idx]));
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_box_scalar_for_union_out_box(&mut f, io, env.registry, spec.node_types[m_idx].as_ref(), 2, 11, 12, num_f64)?;
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::I32Const(0));
    }
    ShapeNode::Dynamic => {
      f.instruction(&Instruction::I32Const(0));
    }
  }

  f.instruction(&Instruction::End);
  Ok(f)
}
