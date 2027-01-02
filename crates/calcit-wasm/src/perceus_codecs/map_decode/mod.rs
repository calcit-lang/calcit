//! Monomorphized `decode-map-as` / `try-decode-map-as` (`JsonValue`, `EdnValue`, `Map`).

mod typed_list;
mod typed_map;
mod wire_composites;
mod wire_scalars;

use std::collections::HashMap;
use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, TypeSection, ValType};

use crate::perceus_codegen::{
  CompileEnv, FN_ALLOC, FN_FREE, FN_RC_DROP, FN_RC_DUP, FN_STR_FROM_RODATA, PerceusCodegenError, TypeRegistry, mem_f64, mem_i32,
  wasm_val_type,
};

use super::data_shape::ShapeNode;
use super::{CodecModulePlan, MapDecodeInputKind, MapShapeDecoderSpec, is_nominal_named, result_str_err_type};

pub(super) struct MapDecodeLocals {
  pub(super) base_i32: u32,
  pub(super) extra_i32: u32,
  pub(super) num_f64: u32,
  pub(super) matched_field: u32,
}

impl MapDecodeLocals {
  pub(super) fn seen_local(&self, k: usize) -> u32 {
    2 + self.base_i32 + (k as u32) * 3
  }

  pub(super) fn val_i32_local(&self, k: usize) -> u32 {
    2 + self.base_i32 + (k as u32) * 3 + 1
  }

  pub(super) fn str_raw_local(&self, k: usize) -> u32 {
    2 + self.base_i32 + (k as u32) * 3 + 2
  }

  pub(super) fn val_f64_local(&self, k: usize) -> u32 {
    2 + self.extra_i32 + 1 + (k as u32)
  }
}

#[derive(Clone, Copy)]
pub(super) struct WireVariantIndices {
  pub(super) is_jv: bool,
  pub(super) v_null: i32,
  pub(super) v_bool: i32,
  pub(super) v_num: i32,
  pub(super) v_str: i32,
  pub(super) v_sym_ev: i32,
  pub(super) v_tag_ev: i32,
  pub(super) v_arr: i32,
  pub(super) v_set_ev: i32,
  pub(super) v_obj: i32,
}

pub(super) fn build_fn_map_decode_entry(
  plan: &CodecModulePlan,
  spec: &MapShapeDecoderSpec,
  env: &CompileEnv<'_>,
) -> Result<Function, PerceusCodegenError> {
  let _ = plan;
  let _ = &spec.key;
  let io = env.import_offset;
  let root_ty = &spec.node_types[spec.graph.root];
  let root_vt = wasm_val_type(root_ty.as_ref());
  let root_fn = spec.node_fn_indices[spec.graph.root];
  let res_ty = result_str_err_type(root_ty.clone());
  let r_layout = env
    .registry
    .lookup_enum_spec(None, res_ty.as_ref(), None)
    .ok_or_else(|| PerceusCodegenError::new("$map_dec_entry", "missing Result layout"))?;
  let ok_idx = r_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
  let err_idx = r_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
  let (err_addr, err_len) = env.registry.lookup_string(b"map value failed DataShape validation");

  // Param 0: input_ptr (i32); Locals: 1=out_box, 2=ok, 3=res_ptr, 4=val_i32, 5=val_f64
  let mut f = Function::new([(4, ValType::I32), (1, ValType::F64)]);

  f.instruction(&Instruction::I32Const(24));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Const(24 << 16));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(root_fn));
  f.instruction(&Instruction::LocalSet(2));

  match root_vt {
    ValType::F64 => {
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::F64Load(mem_f64(8)));
      f.instruction(&Instruction::LocalSet(5));
    }
    _ => {
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));
    }
  }

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(io + FN_FREE));
  // Consume input heap value!
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(io + FN_RC_DROP));

  f.instruction(&Instruction::I32Const(r_layout.total_bytes));
  f.instruction(&Instruction::Call(io + FN_ALLOC));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32Const(r_layout.kind_and_size));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(ok_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(3));
    match root_vt {
      ValType::F64 => {
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::F64Store(mem_f64(16)));
      }
      _ => {
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Store(mem_i32(16)));
      }
    }
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(err_idx));
    f.instruction(&Instruction::I32Store(mem_i32(8)));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(err_addr));
    f.instruction(&Instruction::I32Const(err_len));
    f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
    f.instruction(&Instruction::I32Store(mem_i32(16)));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::End);
  Ok(f)
}

pub(super) fn build_fn_map_decode_node(
  plan: &CodecModulePlan,
  spec: &MapShapeDecoderSpec,
  node_idx: usize,
  env: &CompileEnv<'_>,
  _type_sec: &mut TypeSection,
  _sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let node = &spec.graph.nodes[node_idx];
  let node_ty = &spec.node_types[node_idx];

  let field_slot_count = match node {
    ShapeNode::Struct { fields, .. } => fields.len(),
    ShapeNode::Tuple(slots) => slots.len(),
    ShapeNode::Enum { variants, .. } => variants.iter().map(|(_, ps)| ps.len()).max().unwrap_or(0),
    ShapeNode::Map { .. } => 2,
    _ => 0,
  };

  // Params: 0=in_val(in_vt), 1=out_box(i32)
  // Scratch locals: 2=tag, 3=p, 4=len, 5=i, 6=coll, 7=k_ptr, 8=v_ptr, 9=tmp, 10=num_f64
  let base_i32 = 8u32;
  let extra_i32 = base_i32 + (field_slot_count as u32) * 3;
  let extra_f64 = 1u32 + (field_slot_count as u32);
  let locals = MapDecodeLocals {
    base_i32,
    extra_i32,
    num_f64: 2 + extra_i32,
    matched_field: 6,
  };

  let mut f = Function::new([(extra_i32, ValType::I32), (extra_f64, ValType::F64)]);

  if let ShapeNode::Ref(inner) = node {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
    f.instruction(&Instruction::End);
    return Ok(f);
  }

  let wire_node_mode = match &spec.input_kind {
    MapDecodeInputKind::JsonValue => Some(true),
    MapDecodeInputKind::EdnValue => Some(false),
    MapDecodeInputKind::TypedMap { val_ty, .. } if node_idx != spec.graph.root => {
      if is_nominal_named(val_ty.as_ref(), "JsonValue") {
        Some(true)
      } else if is_nominal_named(val_ty.as_ref(), "EdnValue") {
        Some(false)
      } else {
        None
      }
    }
    _ => None,
  };

  match (&spec.input_kind, wire_node_mode) {
    (_, Some(is_jv)) => {
      let dyn_ty = CalcitTypeAnnotation::TypeRef(
        Arc::from(if is_jv { "calcit.core/JsonValue" } else { "calcit.core/EdnValue" }),
        Arc::new(Vec::new()),
      );
      let d_layout = env
        .registry
        .lookup_enum_spec(None, &dyn_ty, None)
        .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing JsonValue/EdnValue layout"))?;
      let variants = WireVariantIndices {
        is_jv,
        v_null: d_layout
          .resolve_variant_index(&EdnTag::new(if is_jv { "null" } else { "nil" }), None)
          .unwrap_or(0) as i32,
        v_bool: d_layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32,
        v_num: d_layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32,
        v_str: d_layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32,
        v_sym_ev: d_layout.resolve_variant_index(&EdnTag::new("symbol"), None).unwrap_or(99) as i32,
        v_tag_ev: d_layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(99) as i32,
        v_arr: d_layout
          .resolve_variant_index(&EdnTag::new(if is_jv { "array" } else { "list" }), None)
          .unwrap_or(4) as i32,
        v_set_ev: d_layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(99) as i32,
        v_obj: d_layout
          .resolve_variant_index(&EdnTag::new(if is_jv { "object" } else { "map" }), None)
          .unwrap_or(5) as i32,
      };

      if (is_jv && is_nominal_named(node_ty.as_ref(), "JsonValue")) || (!is_jv && is_nominal_named(node_ty.as_ref(), "EdnValue")) {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Call(io + FN_RC_DUP));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::End);
        return Ok(f);
      }

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(2));

      match node {
        ShapeNode::Nil
        | ShapeNode::Unit
        | ShapeNode::Bool
        | ShapeNode::Number
        | ShapeNode::Numeric(_)
        | ShapeNode::String
        | ShapeNode::Symbol
        | ShapeNode::Tag
        | ShapeNode::MapOption { .. }
        | ShapeNode::List(_)
        | ShapeNode::Set(_) => {
          wire_scalars::emit_wire_scalar_or_seq_node(&mut f, spec, node, node_ty, env, variants, &locals)?;
        }
        ShapeNode::Struct { .. } | ShapeNode::Map { .. } | ShapeNode::Enum { .. } | ShapeNode::Tuple(_) | ShapeNode::Union { .. } => {
          wire_composites::emit_wire_composite_node(&mut f, spec, node, node_ty, env, variants, &locals)?;
        }
        _ => {
          f.instruction(&Instruction::I32Const(0));
        }
      }
    }
    (MapDecodeInputKind::TypedMap { key_ty, val_ty }, None) => {
      typed_map::emit_typed_map_node(&mut f, plan, spec, node_idx, node, node_ty, key_ty, val_ty, env, &locals)?;
    }
    (MapDecodeInputKind::TypedList { elem_ty }, None) => {
      typed_list::emit_typed_list_node(&mut f, plan, spec, node_idx, node, node_ty, elem_ty, env, &locals)?;
    }
    (_, None) => unreachable!(),
  }

  f.instruction(&Instruction::End);
  Ok(f)
}

pub(super) fn lookup_any_id_in_registry(registry: &TypeRegistry, key: &str) -> Option<i32> {
  registry.lookup_any_id_by_canonical_key(key)
}
