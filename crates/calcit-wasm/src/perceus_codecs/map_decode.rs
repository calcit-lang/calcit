//! Monomorphized `decode-map-as` / `try-decode-map-as` (`JsonValue`, `EdnValue`, `Map`).

use std::collections::HashMap;
use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, TypeSection, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_LIST_HEAP, DESC_LIST_SCALAR, DESC_SET_HEAP, DESC_SET_SCALAR, EnumLayout, FN_ALLOC, FN_DISPATCH_EQ_BORROW, FN_FREE,
  FN_LIST_PREPARE_APPEND, FN_MAP_PREPARE_INSERT, FN_RC_DROP, FN_RC_DUP, FN_STR_FROM_RODATA, MIN_ALLOC_BYTES, PerceusCodegenError,
  TypeRegistry, classify_ownership, compute_header_size_tag, map_desc_id, mem_f64, mem_i32, wasm_val_type,
};

use super::data_shape::ShapeNode;
use super::edn_parse::{emit_reject_decoded_key_collision, emit_validate_numeric_refinement};
use super::plan::option_needs_tagged_some;
use super::{CodecModulePlan, MapDecodeInputKind, MapShapeDecoderSpec, emit_bytes_eq_const, is_nominal_named, result_str_err_type};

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
  let _ = plan;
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
  let extra_i32 = base_i32 + (field_slot_count as u32) * 2;
  let extra_f64 = 1u32 + (field_slot_count as u32);
  let seen_local = |k: usize| -> u32 { 2 + base_i32 + (k as u32) * 2 };
  let val_i32_local = |k: usize| -> u32 { 2 + base_i32 + (k as u32) * 2 + 1 };
  let val_f64_local = |k: usize| -> u32 { 2 + extra_i32 + 1 + (k as u32) };
  let num_f64 = 2 + extra_i32;
  let matched_field = 6;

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
      let v_null = d_layout
        .resolve_variant_index(&EdnTag::new(if is_jv { "null" } else { "nil" }), None)
        .unwrap_or(0) as i32;
      let v_bool = d_layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
      let v_num = d_layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
      let v_str = d_layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
      let v_tag_ev = d_layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(99) as i32;
      let v_arr = d_layout
        .resolve_variant_index(&EdnTag::new(if is_jv { "array" } else { "list" }), None)
        .unwrap_or(4) as i32;
      let v_set_ev = d_layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(99) as i32;
      let v_obj = d_layout
        .resolve_variant_index(&EdnTag::new(if is_jv { "object" } else { "map" }), None)
        .unwrap_or(5) as i32;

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
            emit_validate_numeric_refinement(&mut f, *kind, num_f64);
          }
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(num_f64));
          f.instruction(&Instruction::F64Store(mem_f64(8)));
          f.instruction(&Instruction::I32Const(1));
        }
        ShapeNode::String | ShapeNode::Symbol => {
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
              emit_bytes_eq_const(&mut f, 7, 4, tname.as_bytes());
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
            emit_bytes_eq_const(&mut f, 8, 9, b"some");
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

          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(5));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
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
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(9));

            if is_set {
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::LocalSet(7));
              f.instruction(&Instruction::Block(BlockType::Empty));
              f.instruction(&Instruction::Loop(BlockType::Empty));
              {
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::LocalGet(9));
                f.instruction(&Instruction::I32GeU);
                f.instruction(&Instruction::BrIf(1));

                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Const(3));
                f.instruction(&Instruction::I32Shl);
                f.instruction(&Instruction::I32Add);
                match inner_vt {
                  ValType::F64 => {
                    f.instruction(&Instruction::F64Load(mem_f64(16)));
                    f.instruction(&Instruction::LocalGet(1));
                    f.instruction(&Instruction::F64Load(mem_f64(8)));
                    f.instruction(&Instruction::F64Eq);
                  }
                  _ if inner_heap => {
                    f.instruction(&Instruction::I32Load(mem_i32(16)));
                    f.instruction(&Instruction::LocalGet(1));
                    f.instruction(&Instruction::I32Load(mem_i32(8)));
                    f.instruction(&Instruction::Call(io + FN_DISPATCH_EQ_BORROW));
                  }
                  _ => {
                    f.instruction(&Instruction::I32Load(mem_i32(16)));
                    f.instruction(&Instruction::LocalGet(1));
                    f.instruction(&Instruction::I32Load(mem_i32(8)));
                    f.instruction(&Instruction::I32Eq);
                  }
                }
                f.instruction(&Instruction::If(BlockType::Empty));
                {
                  if inner_heap {
                    f.instruction(&Instruction::LocalGet(1));
                    f.instruction(&Instruction::I32Load(mem_i32(8)));
                    f.instruction(&Instruction::Call(io + FN_RC_DROP));
                  }
                  f.instruction(&Instruction::LocalGet(6));
                  f.instruction(&Instruction::Call(io + FN_RC_DROP));
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Return);
                }
                f.instruction(&Instruction::End);

                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalSet(7));
                f.instruction(&Instruction::Br(0));
              }
              f.instruction(&Instruction::End);
              f.instruction(&Instruction::End);
            }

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
                f.instruction(&Instruction::I32Store(mem_i32(16)));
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

          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
        }
        ShapeNode::Struct { name, fields, .. } => {
          let s_layout = env
            .registry
            .lookup_struct_spec(None, node_ty.as_ref(), None)
            .ok_or_else(|| PerceusCodegenError::new("$map_dec", format!("missing struct layout for `{name}`")))?;

          let emit_cleanup_seen = |f: &mut Function| {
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

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_obj));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(16)));
          f.instruction(&Instruction::LocalTee(3));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(4));

          for fi in 0..fields.len() {
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(seen_local(fi)));
          }

          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(5));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(matched_field));

            // Entry key and value in `map = local 3`
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalTee(9));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Load(mem_i32(24)));
            f.instruction(&Instruction::LocalSet(8));

            // For EdnValue map, unwrap `:tag` / `:string` key string into `local 7`
            if !is_jv {
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalTee(9));
              f.instruction(&Instruction::I32Const(v_tag_ev));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::LocalGet(9));
              f.instruction(&Instruction::I32Const(v_str));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::I32Or);
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Load(mem_i32(16)));
              f.instruction(&Instruction::LocalSet(7));
              f.instruction(&Instruction::Else);
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::LocalSet(7));
              f.instruction(&Instruction::End);
            }

            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Const(12));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalSet(9));
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalSet(7));

              for (fi, (fname, fnode)) in fields.iter().enumerate() {
                emit_bytes_eq_const(&mut f, 9, 7, fname.as_bytes());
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

                  f.instruction(&Instruction::LocalGet(8));
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::Call(spec.node_fn_indices[*fnode]));
                  f.instruction(&Instruction::I32Eqz);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  emit_cleanup_seen(&mut f);
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Return);
                  f.instruction(&Instruction::End);

                  match fvt {
                    ValType::F64 => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::F64Load(mem_f64(8)));
                      f.instruction(&Instruction::LocalSet(val_f64_local(fi)));
                    }
                    _ => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::I32Load(mem_i32(8)));
                      f.instruction(&Instruction::LocalSet(val_i32_local(fi)));
                    }
                  }
                  f.instruction(&Instruction::I32Const(1));
                  f.instruction(&Instruction::LocalSet(seen_local(fi)));
                  f.instruction(&Instruction::I32Const(1));
                  f.instruction(&Instruction::LocalSet(matched_field));
                }
                f.instruction(&Instruction::End);
              }
            }
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(matched_field));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            emit_cleanup_seen(&mut f);
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(5));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          for (fi, (_, fnode)) in fields.iter().enumerate() {
            let fty = &spec.node_types[*fnode];
            f.instruction(&Instruction::LocalGet(seen_local(fi)));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            if matches!(spec.graph.nodes[*fnode], ShapeNode::MapOption { .. }) || fty.is_option_type() {
              let opt_layout = env
                .registry
                .lookup_enum_spec(None, fty.as_ref(), None)
                .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing Option field layout"))?;
              let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
              f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
              f.instruction(&Instruction::Call(io + FN_ALLOC));
              f.instruction(&Instruction::LocalTee(9));
              f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
              f.instruction(&Instruction::I32Store(mem_i32(4)));
              f.instruction(&Instruction::LocalGet(9));
              f.instruction(&Instruction::I32Const(none_idx));
              f.instruction(&Instruction::I32Store(mem_i32(8)));
              f.instruction(&Instruction::LocalGet(9));
              f.instruction(&Instruction::LocalSet(val_i32_local(fi)));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::LocalSet(seen_local(fi)));
            } else {
              emit_cleanup_seen(&mut f);
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::Return);
            }
            f.instruction(&Instruction::End);
          }

          f.instruction(&Instruction::I32Const(s_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(6));
          f.instruction(&Instruction::I32Const(s_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));

          for (fi, (fname, fnode)) in fields.iter().enumerate() {
            let layout_idx = s_layout
              .resolve_field_index(&EdnTag::new(fname.as_str()), None)
              .ok_or_else(|| PerceusCodegenError::new("$map_dec", format!("unknown struct field `{fname}`")))?;
            let offset = s_layout.field_offset(layout_idx);
            f.instruction(&Instruction::LocalGet(6));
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
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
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

          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_obj));
          f.instruction(&Instruction::I32Ne);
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
          f.instruction(&Instruction::I32Const((16 << 16) | (m_desc & 0xFFFF)));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32Store(mem_i32(12)));

          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(5));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalTee(9));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Load(mem_i32(24)));
            f.instruction(&Instruction::LocalSet(8));

            // For JsonValue object, key `local 7` is a raw `DESC_STRING`; wrap or match for Tag/String
            if is_jv {
              if matches!(spec.graph.nodes[*key], ShapeNode::String) {
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::Call(io + FN_RC_DUP));
              } else if matches!(spec.graph.nodes[*key], ShapeNode::Tag) {
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Const(12));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalSet(9));
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(7));
                let mut open = 0usize;
                for (tname, &tid) in &env.registry.tag_ids {
                  emit_bytes_eq_const(&mut f, 9, 7, tname.as_bytes());
                  f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                  open += 1;
                  f.instruction(&Instruction::I32Const(tid));
                  f.instruction(&Instruction::Else);
                }
                f.instruction(&Instruction::I32Const(0));
                for _ in 0..open {
                  f.instruction(&Instruction::End);
                }
                f.instruction(&Instruction::LocalTee(7));
                f.instruction(&Instruction::I32Eqz);
                f.instruction(&Instruction::If(BlockType::Empty));
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::Call(io + FN_RC_DROP));
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::Return);
                f.instruction(&Instruction::End);
              } else {
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::Call(io + FN_RC_DROP));
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::Return);
              }
            } else {
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::Call(spec.node_fn_indices[*key]));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::Call(io + FN_RC_DROP));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);
              match k_vt {
                ValType::F64 => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::F64Load(mem_f64(8)));
                  f.instruction(&Instruction::LocalSet(num_f64));
                }
                _ => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalSet(7));
                }
              }
            }

            let key_local = if k_vt == ValType::F64 { num_f64 } else { 7 };
            emit_reject_decoded_key_collision(&mut f, io, 6, 9, key_local, k_vt, k_heap);

            f.instruction(&Instruction::LocalGet(8));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::Call(spec.node_fn_indices[*value]));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            if k_heap {
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::Call(io + FN_RC_DROP));
            }
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(9));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Const(m_desc));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
            f.instruction(&Instruction::LocalTee(6));
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalTee(9));
            match k_vt {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(num_f64));
                f.instruction(&Instruction::F64Store(mem_f64(16)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Store(mem_i32(16)));
              }
            }
            f.instruction(&Instruction::LocalGet(9));
            match v_vt {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::F64Load(mem_f64(8)));
                f.instruction(&Instruction::F64Store(mem_f64(24)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::I32Store(mem_i32(24)));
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

          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
        }
        ShapeNode::Enum { variants, .. } => {
          let e_layout = env
            .registry
            .lookup_enum_spec(None, node_ty.as_ref(), None)
            .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing enum layout"))?;

          // 0-arity variant encoded as `"variant"` string or `:variant` tag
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
            for (vname, payloads) in variants {
              if !payloads.is_empty() {
                continue;
              }
              let v_idx = e_layout
                .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
                .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing variant"))? as i32;
              emit_bytes_eq_const(&mut f, 7, 4, vname.as_bytes());
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::I32Const(e_layout.total_bytes));
              f.instruction(&Instruction::Call(io + FN_ALLOC));
              f.instruction(&Instruction::LocalTee(6));
              f.instruction(&Instruction::I32Const(e_layout.kind_and_size));
              f.instruction(&Instruction::I32Store(mem_i32(4)));
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Const(v_idx));
              f.instruction(&Instruction::I32Store(mem_i32(8)));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(6));
              f.instruction(&Instruction::I32Store(mem_i32(8)));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);
            }
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
          }
          f.instruction(&Instruction::End);

          // Array `["variant", p0, ...]`
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(v_arr));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalTee(3));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalTee(4));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalTee(9));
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

            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Load(mem_i32(16)));
            f.instruction(&Instruction::LocalTee(9));
            f.instruction(&Instruction::I32Const(12));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(9));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(8));

            for (vname, payloads) in variants {
              let v_idx = e_layout
                .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
                .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing variant"))? as i32;
              emit_bytes_eq_const(&mut f, 7, 8, vname.as_bytes());
              f.instruction(&Instruction::If(BlockType::Empty));
              {
                f.instruction(&Instruction::LocalGet(4));
                f.instruction(&Instruction::I32Const((1 + payloads.len()) as i32));
                f.instruction(&Instruction::I32Ne);
                f.instruction(&Instruction::If(BlockType::Empty));
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::Return);
                f.instruction(&Instruction::End);

                for (pi, &pnode) in payloads.iter().enumerate() {
                  f.instruction(&Instruction::LocalGet(3));
                  f.instruction(&Instruction::I32Load(mem_i32(16 + ((1 + pi) as u64) * 8)));
                  f.instruction(&Instruction::LocalGet(1));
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
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::F64Load(mem_f64(8)));
                      f.instruction(&Instruction::LocalSet(val_f64_local(pi)));
                    }
                    _ => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::I32Load(mem_i32(8)));
                      f.instruction(&Instruction::LocalSet(val_i32_local(pi)));
                    }
                  }
                }

                f.instruction(&Instruction::I32Const(e_layout.total_bytes));
                f.instruction(&Instruction::Call(io + FN_ALLOC));
                f.instruction(&Instruction::LocalTee(6));
                f.instruction(&Instruction::I32Const(e_layout.kind_and_size));
                f.instruction(&Instruction::I32Store(mem_i32(4)));
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Const(v_idx));
                f.instruction(&Instruction::I32Store(mem_i32(8)));
                for (pi, &pnode) in payloads.iter().enumerate() {
                  f.instruction(&Instruction::LocalGet(6));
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
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::LocalGet(6));
                f.instruction(&Instruction::I32Store(mem_i32(8)));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::Return);
              }
              f.instruction(&Instruction::End);
            }
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::I32Const(0));
        }
        ShapeNode::Tuple(slots) => {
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
          f.instruction(&Instruction::I32Const(slots.len() as i32));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          for (si, &snode) in slots.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(3));
            f.instruction(&Instruction::I32Load(mem_i32(16 + (si as u64) * 8)));
            f.instruction(&Instruction::LocalGet(1));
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
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::F64Load(mem_f64(8)));
                f.instruction(&Instruction::LocalSet(val_f64_local(si)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(1));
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
          f.instruction(&Instruction::LocalTee(6));
          f.instruction(&Instruction::I32Const(kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(slots.len() as i32));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Const(slots.len() as i32));
          f.instruction(&Instruction::I32Store(mem_i32(12)));

          for (si, &snode) in slots.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(6));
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
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
        }
        _ => {
          f.instruction(&Instruction::I32Const(0));
        }
      }
    }
    (MapDecodeInputKind::TypedMap { key_ty, val_ty }, None) => {
      if node_idx == spec.graph.root {
        match node {
          ShapeNode::Struct { name, fields, .. } => {
            let s_layout = env
              .registry
              .lookup_struct_spec(None, node_ty.as_ref(), None)
              .ok_or_else(|| PerceusCodegenError::new("$map_dec", format!("missing struct layout for `{name}`")))?;
            let val_vt = wasm_val_type(val_ty.as_ref());
            let key_is_str = matches!(key_ty.as_ref(), CalcitTypeAnnotation::String);
            let key_is_tag = matches!(key_ty.as_ref(), CalcitTypeAnnotation::Tag);

            let emit_cleanup_seen = |f: &mut Function| {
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

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(4));
            for fi in 0..fields.len() {
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::LocalSet(seen_local(fi)));
            }

            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(5));
            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::LocalGet(4));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::BrIf(1));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::LocalSet(matched_field));

              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::I32Const(4));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalTee(9));
              f.instruction(&Instruction::I32Load(mem_i32(16)));
              f.instruction(&Instruction::LocalSet(7));

              for (fi, (fname, fnode)) in fields.iter().enumerate() {
                if key_is_tag {
                  let tid = env.registry.tag_ids.get(fname.as_str()).copied().unwrap_or(-1);
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(tid));
                  f.instruction(&Instruction::I32Eq);
                } else if key_is_str {
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Const(12));
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::LocalSet(2));
                  f.instruction(&Instruction::LocalGet(7));
                  f.instruction(&Instruction::I32Load(mem_i32(8)));
                  f.instruction(&Instruction::LocalSet(3));
                  emit_bytes_eq_const(&mut f, 2, 3, fname.as_bytes());
                } else {
                  f.instruction(&Instruction::I32Const(0));
                }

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

                  f.instruction(&Instruction::LocalGet(9));
                  match val_vt {
                    ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(24))),
                    _ => f.instruction(&Instruction::I32Load(mem_i32(24))),
                  };
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::Call(spec.node_fn_indices[*fnode]));
                  f.instruction(&Instruction::I32Eqz);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  emit_cleanup_seen(&mut f);
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Return);
                  f.instruction(&Instruction::End);

                  match fvt {
                    ValType::F64 => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::F64Load(mem_f64(8)));
                      f.instruction(&Instruction::LocalSet(val_f64_local(fi)));
                    }
                    _ => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::I32Load(mem_i32(8)));
                      f.instruction(&Instruction::LocalSet(val_i32_local(fi)));
                    }
                  }
                  f.instruction(&Instruction::I32Const(1));
                  f.instruction(&Instruction::LocalSet(seen_local(fi)));
                  f.instruction(&Instruction::I32Const(1));
                  f.instruction(&Instruction::LocalSet(matched_field));
                }
                f.instruction(&Instruction::End);
              }

              f.instruction(&Instruction::LocalGet(matched_field));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::If(BlockType::Empty));
              emit_cleanup_seen(&mut f);
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);

              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalSet(5));
              f.instruction(&Instruction::Br(0));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);

            for (fi, (_, fnode)) in fields.iter().enumerate() {
              let fty = &spec.node_types[*fnode];
              f.instruction(&Instruction::LocalGet(seen_local(fi)));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::If(BlockType::Empty));
              if matches!(spec.graph.nodes[*fnode], ShapeNode::MapOption { .. }) || fty.is_option_type() {
                let opt_layout = env
                  .registry
                  .lookup_enum_spec(None, fty.as_ref(), None)
                  .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing Option field layout"))?;
                let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
                f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
                f.instruction(&Instruction::Call(io + FN_ALLOC));
                f.instruction(&Instruction::LocalTee(9));
                f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
                f.instruction(&Instruction::I32Store(mem_i32(4)));
                f.instruction(&Instruction::LocalGet(9));
                f.instruction(&Instruction::I32Const(none_idx));
                f.instruction(&Instruction::I32Store(mem_i32(8)));
                f.instruction(&Instruction::LocalGet(9));
                f.instruction(&Instruction::LocalSet(val_i32_local(fi)));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::LocalSet(seen_local(fi)));
              } else {
                emit_cleanup_seen(&mut f);
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::Return);
              }
              f.instruction(&Instruction::End);
            }

            f.instruction(&Instruction::I32Const(s_layout.total_bytes));
            f.instruction(&Instruction::Call(io + FN_ALLOC));
            f.instruction(&Instruction::LocalTee(6));
            f.instruction(&Instruction::I32Const(s_layout.kind_and_size));
            f.instruction(&Instruction::I32Store(mem_i32(4)));
            for (fi, (fname, fnode)) in fields.iter().enumerate() {
              let layout_idx = s_layout
                .resolve_field_index(&EdnTag::new(fname.as_str()), None)
                .ok_or_else(|| PerceusCodegenError::new("$map_dec", format!("unknown struct field `{fname}`")))?;
              let offset = s_layout.field_offset(layout_idx);
              f.instruction(&Instruction::LocalGet(6));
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
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::I32Store(mem_i32(8)));
            f.instruction(&Instruction::I32Const(1));
          }
          ShapeNode::Map { key, value } => {
            let same_map = env.registry.monomorphized_type_key(node_ty.as_ref(), 0)
              == env
                .registry
                .monomorphized_type_key(&CalcitTypeAnnotation::Map(key_ty.clone(), val_ty.clone()), 0);
            if same_map {
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::Call(io + FN_RC_DUP));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Store(mem_i32(8)));
              f.instruction(&Instruction::I32Const(1));
            } else {
              let out_kt = &spec.node_types[*key];
              let out_vt = &spec.node_types[*value];
              let in_k_vt = wasm_val_type(key_ty.as_ref());
              let in_v_vt = wasm_val_type(val_ty.as_ref());
              let out_k_vt = wasm_val_type(out_kt.as_ref());
              let out_v_vt = wasm_val_type(out_vt.as_ref());
              let out_k_heap = classify_ownership(out_kt.as_ref()).is_heap_managed() && out_k_vt == ValType::I32;
              let out_v_heap = classify_ownership(out_vt.as_ref()).is_heap_managed() && out_v_vt == ValType::I32;
              let same_k =
                env.registry.monomorphized_type_key(key_ty.as_ref(), 0) == env.registry.monomorphized_type_key(out_kt.as_ref(), 0);
              let k_conv_fn = spec.child_key_decoder_key.as_deref().and_then(|ck| {
                plan
                  .map_decoders
                  .get(ck)
                  .map(|child_spec| child_spec.node_fn_indices[child_spec.graph.root])
              });
              let v_conv_fn = if let Some(vk) = spec.child_val_decoder_key.as_deref() {
                let child_spec = &plan.map_decoders[vk];
                child_spec.node_fn_indices[child_spec.graph.root]
              } else {
                spec.node_fn_indices[*value]
              };

              if !same_k && k_conv_fn.is_none() {
                f.instruction(&Instruction::I32Const(0));
              } else {
                let m_desc = map_desc_id(out_k_heap, out_v_heap);
                f.instruction(&Instruction::I32Const(16));
                f.instruction(&Instruction::Call(io + FN_ALLOC));
                f.instruction(&Instruction::LocalTee(6));
                f.instruction(&Instruction::I32Const((16 << 16) | m_desc));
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
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::LocalSet(7));

                  if let Some(k_fn) = k_conv_fn {
                    f.instruction(&Instruction::LocalGet(7));
                    match in_k_vt {
                      ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
                      _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
                    };
                    f.instruction(&Instruction::LocalGet(1));
                    f.instruction(&Instruction::Call(k_fn));
                    f.instruction(&Instruction::I32Eqz);
                    f.instruction(&Instruction::If(BlockType::Empty));
                    f.instruction(&Instruction::LocalGet(6));
                    f.instruction(&Instruction::Call(io + FN_RC_DROP));
                    f.instruction(&Instruction::I32Const(0));
                    f.instruction(&Instruction::Return);
                    f.instruction(&Instruction::End);

                    match out_k_vt {
                      ValType::F64 => {
                        f.instruction(&Instruction::LocalGet(1));
                        f.instruction(&Instruction::F64Load(mem_f64(8)));
                        f.instruction(&Instruction::LocalSet(val_f64_local(0)));
                      }
                      _ => {
                        f.instruction(&Instruction::LocalGet(1));
                        f.instruction(&Instruction::I32Load(mem_i32(8)));
                        f.instruction(&Instruction::LocalSet(2));
                      }
                    }

                    // Check converted key collision with existing keys in output map.
                    f.instruction(&Instruction::LocalGet(6));
                    f.instruction(&Instruction::I32Load(mem_i32(8)));
                    f.instruction(&Instruction::LocalSet(9));
                    f.instruction(&Instruction::I32Const(0));
                    f.instruction(&Instruction::LocalSet(8));
                    f.instruction(&Instruction::Block(BlockType::Empty));
                    f.instruction(&Instruction::Loop(BlockType::Empty));
                    {
                      f.instruction(&Instruction::LocalGet(8));
                      f.instruction(&Instruction::LocalGet(9));
                      f.instruction(&Instruction::I32GeU);
                      f.instruction(&Instruction::BrIf(1));

                      f.instruction(&Instruction::LocalGet(6));
                      f.instruction(&Instruction::LocalGet(8));
                      f.instruction(&Instruction::I32Const(4));
                      f.instruction(&Instruction::I32Shl);
                      f.instruction(&Instruction::I32Add);
                      match out_k_vt {
                        ValType::F64 => {
                          f.instruction(&Instruction::F64Load(mem_f64(16)));
                          f.instruction(&Instruction::LocalGet(val_f64_local(0)));
                          f.instruction(&Instruction::F64Eq);
                        }
                        _ if out_k_heap => {
                          f.instruction(&Instruction::I32Load(mem_i32(16)));
                          f.instruction(&Instruction::LocalGet(2));
                          f.instruction(&Instruction::Call(io + FN_DISPATCH_EQ_BORROW));
                        }
                        _ => {
                          f.instruction(&Instruction::I32Load(mem_i32(16)));
                          f.instruction(&Instruction::LocalGet(2));
                          f.instruction(&Instruction::I32Eq);
                        }
                      }
                      f.instruction(&Instruction::If(BlockType::Empty));
                      if out_k_heap {
                        f.instruction(&Instruction::LocalGet(2));
                        f.instruction(&Instruction::Call(io + FN_RC_DROP));
                      }
                      f.instruction(&Instruction::LocalGet(6));
                      f.instruction(&Instruction::Call(io + FN_RC_DROP));
                      f.instruction(&Instruction::I32Const(0));
                      f.instruction(&Instruction::Return);
                      f.instruction(&Instruction::End);

                      f.instruction(&Instruction::LocalGet(8));
                      f.instruction(&Instruction::I32Const(1));
                      f.instruction(&Instruction::I32Add);
                      f.instruction(&Instruction::LocalSet(8));
                      f.instruction(&Instruction::Br(0));
                    }
                    f.instruction(&Instruction::End);
                    f.instruction(&Instruction::End);
                  } else {
                    f.instruction(&Instruction::LocalGet(7));
                    match out_k_vt {
                      ValType::F64 => {
                        f.instruction(&Instruction::F64Load(mem_f64(16)));
                        f.instruction(&Instruction::LocalSet(val_f64_local(0)));
                      }
                      _ => {
                        f.instruction(&Instruction::I32Load(mem_i32(16)));
                        f.instruction(&Instruction::LocalSet(2));
                        if out_k_heap {
                          f.instruction(&Instruction::LocalGet(2));
                          f.instruction(&Instruction::Call(io + FN_RC_DUP));
                        }
                      }
                    }
                  }

                  f.instruction(&Instruction::LocalGet(7));
                  match in_v_vt {
                    ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(24))),
                    _ => f.instruction(&Instruction::I32Load(mem_i32(24))),
                  };
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::Call(v_conv_fn));
                  f.instruction(&Instruction::I32Eqz);
                  f.instruction(&Instruction::If(BlockType::Empty));
                  if out_k_heap {
                    f.instruction(&Instruction::LocalGet(2));
                    f.instruction(&Instruction::Call(io + FN_RC_DROP));
                  }
                  f.instruction(&Instruction::LocalGet(6));
                  f.instruction(&Instruction::Call(io + FN_RC_DROP));
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Return);
                  f.instruction(&Instruction::End);

                  match out_v_vt {
                    ValType::F64 => {
                      f.instruction(&Instruction::LocalGet(1));
                      f.instruction(&Instruction::F64Load(mem_f64(8)));
                      f.instruction(&Instruction::LocalSet(val_f64_local(1)));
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
                  f.instruction(&Instruction::I32Const(m_desc));
                  f.instruction(&Instruction::I32Const(0));
                  f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
                  f.instruction(&Instruction::LocalTee(6));
                  f.instruction(&Instruction::LocalGet(9));
                  f.instruction(&Instruction::I32Const(4));
                  f.instruction(&Instruction::I32Shl);
                  f.instruction(&Instruction::I32Add);
                  f.instruction(&Instruction::LocalTee(7));
                  match out_k_vt {
                    ValType::F64 => {
                      f.instruction(&Instruction::LocalGet(val_f64_local(0)));
                      f.instruction(&Instruction::F64Store(mem_f64(16)));
                    }
                    _ => {
                      f.instruction(&Instruction::LocalGet(2));
                      f.instruction(&Instruction::I32Store(mem_i32(16)));
                    }
                  }
                  f.instruction(&Instruction::LocalGet(7));
                  match out_v_vt {
                    ValType::F64 => {
                      f.instruction(&Instruction::LocalGet(val_f64_local(1)));
                      f.instruction(&Instruction::F64Store(mem_f64(24)));
                    }
                    _ => {
                      f.instruction(&Instruction::LocalGet(5));
                      f.instruction(&Instruction::I32Store(mem_i32(24)));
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
            }
          }
          _ => {
            f.instruction(&Instruction::I32Const(0));
          }
        }
      } else {
        // Value conversion from `val_ty` -> `node_ty`
        let in_vt = wasm_val_type(val_ty.as_ref());
        let out_vt = wasm_val_type(node_ty.as_ref());
        let input_key = env.registry.monomorphized_type_key(val_ty.as_ref(), 0);
        let target_key = env.registry.monomorphized_type_key(node_ty.as_ref(), 0);
        let same_type = input_key.is_some() && input_key == target_key;
        if let ShapeNode::MapOption { inner, .. } = node
          && !same_type
        {
          let opt_layout = env
            .registry
            .lookup_enum_spec(None, node_ty.as_ref(), None)
            .ok_or_else(|| PerceusCodegenError::new("$map_dec", "missing Option layout"))?;
          let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
          let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
          let inner_vt = wasm_val_type(spec.node_types[*inner].as_ref());
          let nil_id = matches!(val_ty.as_ref(), CalcitTypeAnnotation::Any)
            .then(|| lookup_any_id_in_registry(env.registry, "nil"))
            .flatten();
          let is_nil = matches!(val_ty.as_ref(), CalcitTypeAnnotation::Nil);
          if !option_needs_tagged_some(&spec.graph, *inner) && (is_nil || nil_id.is_some()) {
            if let Some(nil_id) = nil_id {
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::I32Const(nil_id));
              f.instruction(&Instruction::I32Eq);
            } else {
              f.instruction(&Instruction::I32Const(1));
            }
            f.instruction(&Instruction::If(BlockType::Empty));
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
            f.instruction(&Instruction::End);
          }
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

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
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::F64Load(mem_f64(8)));
              f.instruction(&Instruction::F64Store(mem_f64(16)));
            }
            _ => {
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::I32Store(mem_i32(16)));
            }
          }
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
        } else if matches!(val_ty.as_ref(), CalcitTypeAnnotation::Any) {
          // Unbox `DESC_ANY` (`+8` = type_tag_id, `+16` = payload)
          let target_key = env.registry.monomorphized_type_key(node_ty.as_ref(), 0).unwrap_or_default();
          // Note: if `node` is `Numeric(kind)`, `Any` might hold `Number` ("number") or exact numeric!
          let mut matching_ids: Vec<i32> = Vec::new();
          if let Some(id) = env.registry.monomorphized_type_key(node_ty.as_ref(), 0)
            && let Some(any_id) = lookup_any_id_in_registry(env.registry, &id)
          {
            matching_ids.push(any_id);
          }
          if matches!(node, ShapeNode::Numeric(_))
            && let Some(num_id) = lookup_any_id_in_registry(env.registry, "number")
            && !matching_ids.contains(&num_id)
          {
            matching_ids.push(num_id);
          }
          let _ = target_key;
          if matching_ids.is_empty() {
            f.instruction(&Instruction::I32Const(0));
          } else {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(2));
            f.instruction(&Instruction::I32Const(0));
            for mid in matching_ids {
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I32Const(mid));
              f.instruction(&Instruction::I32Eq);
              f.instruction(&Instruction::I32Or);
            }
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              match out_vt {
                ValType::F64 => {
                  f.instruction(&Instruction::LocalGet(0));
                  f.instruction(&Instruction::F64Load(mem_f64(16)));
                  f.instruction(&Instruction::LocalSet(num_f64));
                  if let ShapeNode::Numeric(kind) = node {
                    emit_validate_numeric_refinement(&mut f, *kind, num_f64);
                  }
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(num_f64));
                  f.instruction(&Instruction::F64Store(mem_f64(8)));
                }
                _ => {
                  f.instruction(&Instruction::LocalGet(0));
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::LocalSet(3));
                  if classify_ownership(node_ty.as_ref()).is_heap_managed() {
                    f.instruction(&Instruction::LocalGet(3));
                    f.instruction(&Instruction::Call(io + FN_RC_DUP));
                  }
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(3));
                  f.instruction(&Instruction::I32Store(mem_i32(8)));
                }
              }
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::Return);
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::I32Const(0));
          }
        } else if is_nominal_named(val_ty.as_ref(), "JsonValue") || is_nominal_named(val_ty.as_ref(), "EdnValue") {
          f.instruction(&Instruction::I32Const(0));
        } else if in_vt == out_vt
          && (same_type
            || (matches!(val_ty.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
              && matches!(node, ShapeNode::Number | ShapeNode::Numeric(_))))
        {
          match out_vt {
            ValType::F64 => {
              if let ShapeNode::Numeric(kind) = node {
                emit_validate_numeric_refinement(&mut f, *kind, 0);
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
        } else {
          f.instruction(&Instruction::I32Const(0));
        }
      }
    }
    (MapDecodeInputKind::TypedList { elem_ty }, None) => {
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
                  f.instruction(&Instruction::I32Store(mem_i32(16)));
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
        if in_vt == out_vt
          && (same_type
            || (matches!(elem_ty.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_))
              && matches!(node, ShapeNode::Number | ShapeNode::Numeric(_))))
        {
          match out_vt {
            ValType::F64 => {
              if let ShapeNode::Numeric(kind) = node {
                emit_validate_numeric_refinement(&mut f, *kind, 0);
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
        } else {
          f.instruction(&Instruction::I32Const(0));
        }
      }
    }
    (_, None) => unreachable!(),
  }

  f.instruction(&Instruction::End);
  Ok(f)
}

fn lookup_any_id_in_registry(registry: &TypeRegistry, key: &str) -> Option<i32> {
  registry.lookup_any_id_by_canonical_key(key)
}
