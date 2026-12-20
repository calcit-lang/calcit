//! Monomorphized `encode-map-as` (Struct / Enum / Collection -> Map / EdnValue).

use std::collections::HashMap;
use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_ANY, DESC_BUFFER, DESC_LIST_HEAP, DESC_LIST_SCALAR, DESC_MAP_HH, DESC_MAP_SS, DESC_REF_HEAP, DESC_REF_SCALAR,
  DESC_SET_HEAP, DESC_SET_SCALAR, DESC_STRING, DESC_SYMBOL, EnumLayout, FN_ALLOC, FN_DISPATCH_EQ_BORROW, FN_LIST_PREPARE_APPEND,
  FN_MAP_PREPARE_INSERT, FN_RC_DROP, FN_RC_DUP, FN_STR_FROM_RODATA, MIN_ALLOC_BYTES, PerceusCodegenError, TypeRegistry,
  classify_ownership, compute_header_size_tag, extract_applied_type_args, extract_list_elem_type, extract_map_kv_types,
  extract_set_elem_type, map_desc_id, mem_f64, mem_i32, unwrap_schema_alias, wasm_val_type,
};

use super::data_shape::ShapeNode;
use super::plan::option_needs_tagged_some;
use super::{CodecModulePlan, MapShapeEncoderSpec, is_nominal_named};

pub(super) fn build_fn_map_encode_entry(spec: &MapShapeEncoderSpec, env: &CompileEnv<'_>) -> Function {
  let io = env.import_offset;
  let root_task = &spec.tasks[spec.root_task_idx];
  let in_vt = wasm_val_type(root_task.in_ty.as_ref());
  let out_vt = wasm_val_type(root_task.out_ty.as_ref());
  let in_is_heap = classify_ownership(root_task.in_ty.as_ref()).is_heap_managed() && in_vt == ValType::I32;

  // Param 0: in_val (owned); Local 1: out_val
  let mut f = Function::new([(1, out_vt)]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(root_task.fn_idx));
  f.instruction(&Instruction::LocalSet(1));
  if in_is_heap {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(io + FN_RC_DROP));
  }
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::End);
  f
}

fn lookup_map_encode_child_fn(
  spec: &MapShapeEncoderSpec,
  child_node_idx: usize,
  child_out_ty: &CalcitTypeAnnotation,
  registry: &TypeRegistry,
) -> Result<u32, PerceusCodegenError> {
  let norm = unwrap_schema_alias(child_out_ty).unwrap_or_else(|| Arc::new(child_out_ty.clone()));
  let key = registry
    .monomorphized_type_key(norm.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new("$map_enc", format!("missing child type key `{norm:?}`")))?;
  let &t_idx = spec
    .task_lookup
    .get(&(child_node_idx, key.clone()))
    .ok_or_else(|| PerceusCodegenError::new("$map_enc", format!("missing task `({child_node_idx}, {key})`")))?;
  Ok(spec.tasks[t_idx].fn_idx)
}

fn emit_map_encode_union(
  f: &mut Function,
  spec: &MapShapeEncoderSpec,
  members: &[usize],
  out_ty: &CalcitTypeAnnotation,
  env: &CompileEnv<'_>,
) -> Result<(), PerceusCodegenError> {
  let out_vt = wasm_val_type(out_ty);
  // Flatten nested unions cycle-safely.
  let mut flat = Vec::new();
  let mut stack: Vec<usize> = members.iter().rev().copied().collect();
  let mut seen = std::collections::HashSet::new();
  while let Some(idx) = stack.pop() {
    if !seen.insert(idx) {
      continue;
    }
    if let ShapeNode::Union { members: sub, .. } = &spec.graph.nodes[idx] {
      for &m in sub.iter().rev() {
        stack.push(m);
      }
    } else {
      flat.push(idx);
    }
  }

  // Load `desc_id = mem_i32(4) & 0xFFFF` into local 2.
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::I32Const(0xFFFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(2));

  let mut open = 0usize;
  for m_idx in flat {
    let m_node = &spec.graph.nodes[m_idx];
    let m_ty = unwrap_schema_alias(spec.node_in_types[m_idx].as_ref()).unwrap_or_else(|| spec.node_in_types[m_idx].clone());
    let c_fn = lookup_map_encode_child_fn(spec, m_idx, out_ty, env.registry)?;
    let is_scalar = classify_ownership(m_ty.as_ref()).is_scalar();

    if is_scalar {
      let canonical_ty = match m_ty.as_ref() {
        CalcitTypeAnnotation::Numeric(_) => &CalcitTypeAnnotation::Number,
        other => other,
      };
      let Some(any_id) = env.registry.lookup_any_type_id(canonical_ty, "") else {
        continue;
      };
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(DESC_ANY));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Const(any_id));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::End);
    } else {
      match m_node {
        ShapeNode::String => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(DESC_STRING));
          f.instruction(&Instruction::I32Eq);
        }
        ShapeNode::Symbol => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(DESC_SYMBOL));
          f.instruction(&Instruction::I32Eq);
        }
        ShapeNode::Buffer => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(DESC_BUFFER));
          f.instruction(&Instruction::I32Eq);
        }
        ShapeNode::List(_) => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(DESC_LIST_SCALAR));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::I32Or);
        }
        ShapeNode::Tuple(_) => {
          if let Some(s_layout) = env.registry.lookup_struct_spec(None, m_ty.as_ref(), None) {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(s_layout.desc_id));
            f.instruction(&Instruction::I32Eq);
          } else {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(DESC_LIST_SCALAR));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::I32Or);
          }
        }
        ShapeNode::Set(_) => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(DESC_SET_SCALAR));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::I32Or);
        }
        ShapeNode::Map { .. } => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(DESC_MAP_SS));
          f.instruction(&Instruction::I32GeS);
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(DESC_MAP_HH));
          f.instruction(&Instruction::I32LeS);
          f.instruction(&Instruction::I32And);
        }
        ShapeNode::Ref(_) => {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(DESC_REF_SCALAR));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(DESC_REF_HEAP));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::I32Or);
        }
        ShapeNode::Struct { .. } => {
          let Some(s_layout) = env.registry.lookup_struct_spec(None, m_ty.as_ref(), None) else {
            continue;
          };
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(s_layout.desc_id));
          f.instruction(&Instruction::I32Eq);
        }
        ShapeNode::Enum { .. } | ShapeNode::MapOption { .. } => {
          let Some(e_layout) = env.registry.lookup_enum_spec(None, m_ty.as_ref(), None) else {
            continue;
          };
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(e_layout.desc_id));
          f.instruction(&Instruction::I32Eq);
        }
        _ => continue,
      }
    }

    f.instruction(&Instruction::If(BlockType::Result(out_vt)));
    open += 1;
    if is_scalar {
      f.instruction(&Instruction::LocalGet(0));
      match wasm_val_type(m_ty.as_ref()) {
        ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
        _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
      };
    } else {
      f.instruction(&Instruction::LocalGet(0));
    }
    f.instruction(&Instruction::Call(c_fn));
    f.instruction(&Instruction::Else);
  }

  f.instruction(&Instruction::Unreachable);
  for _ in 0..open {
    f.instruction(&Instruction::End);
  }
  Ok(())
}

pub(super) fn build_fn_map_encode_node(
  plan: &CodecModulePlan,
  spec: &MapShapeEncoderSpec,
  task_idx: usize,
  env: &CompileEnv<'_>,
) -> Result<Function, PerceusCodegenError> {
  let io = env.import_offset;
  let task = &spec.tasks[task_idx];
  let node = &spec.graph.nodes[task.node_idx];
  let in_ty = &task.in_ty;
  let out_ty = &task.out_ty;

  let slot_count = match node {
    ShapeNode::Tuple(slots) => slots.len(),
    _ => 0,
  };
  // Param 0: in_val (borrowed)
  // Locals: 1=coll, 2=len, 3=i, 4=k_i32, 5=v_i32, 6=tmp, 7=tmp2, 8=dup_flag, plus tuple slot locals
  let base_i32 = 8u32;
  let extra_i32 = base_i32 + (slot_count as u32);
  let extra_f64 = 2u32 + (slot_count as u32); // k_f64, v_f64, plus tuple f64 slots
  let k_f64 = 1 + extra_i32;
  let v_f64 = 2 + extra_i32;
  let slot_i32_loc = |si: usize| -> u32 { 1 + base_i32 + (si as u32) };
  let slot_f64_loc = |si: usize| -> u32 { 3 + extra_i32 + (si as u32) };

  let mut f = Function::new([(extra_i32, ValType::I32), (extra_f64, ValType::F64)]);

  if is_nominal_named(out_ty.as_ref(), "EdnValue") {
    let ev_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/EdnValue"), Arc::new(Vec::new()));
    let ev_layout = env
      .registry
      .lookup_enum_spec(None, &ev_ty, None)
      .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing EdnValue layout"))?;
    let v_nil = ev_layout.resolve_variant_index(&EdnTag::new("nil"), None).unwrap_or(0) as i32;
    let v_bool = ev_layout.resolve_variant_index(&EdnTag::new("bool"), None).unwrap_or(1) as i32;
    let v_num = ev_layout.resolve_variant_index(&EdnTag::new("number"), None).unwrap_or(2) as i32;
    let v_str = ev_layout.resolve_variant_index(&EdnTag::new("string"), None).unwrap_or(3) as i32;
    let v_sym = ev_layout.resolve_variant_index(&EdnTag::new("symbol"), None).unwrap_or(4) as i32;
    let v_tag = ev_layout.resolve_variant_index(&EdnTag::new("tag"), None).unwrap_or(5) as i32;
    let v_list = ev_layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(6) as i32;
    let v_set = ev_layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(7) as i32;
    let v_map = ev_layout.resolve_variant_index(&EdnTag::new("map"), None).unwrap_or(8) as i32;

    let emit_ev_nil = |f: &mut Function| {
      f.instruction(&Instruction::I32Const(ev_layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(6));
      f.instruction(&Instruction::I32Const(ev_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(v_nil));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(6));
    };
    let emit_ev_i32 = |f: &mut Function, v_idx: i32, payload_loc: u32| {
      f.instruction(&Instruction::I32Const(ev_layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(6));
      f.instruction(&Instruction::I32Const(ev_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(v_idx));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::LocalGet(payload_loc));
      f.instruction(&Instruction::I32Store(mem_i32(16)));
      f.instruction(&Instruction::LocalGet(6));
    };

    let emit_wrap_tagged_some = |f: &mut Function, payload_local: u32| {
      let (some_addr, some_len) = env.registry.lookup_string(b"some");
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(2));
      f.instruction(&Instruction::I32Const((16 << 16) | DESC_LIST_HEAP));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      f.instruction(&Instruction::I32Const(some_addr));
      f.instruction(&Instruction::I32Const(some_len));
      f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
      f.instruction(&Instruction::LocalSet(3));
      emit_ev_i32(f, v_tag, 3);
      f.instruction(&Instruction::LocalSet(3));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
      f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
      f.instruction(&Instruction::LocalTee(2));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Store(mem_i32(16)));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
      f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
      f.instruction(&Instruction::LocalTee(2));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(payload_local));
      f.instruction(&Instruction::I32Store(mem_i32(16)));

      emit_ev_i32(f, v_list, 2);
    };

    if is_nominal_named(in_ty.as_ref(), "EdnValue") {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::Call(io + FN_RC_DUP));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::End);
      return Ok(f);
    }

    match node {
      ShapeNode::Nil | ShapeNode::Unit => emit_ev_nil(&mut f),
      ShapeNode::Bool => emit_ev_i32(&mut f, v_bool, 0),
      ShapeNode::Number | ShapeNode::Numeric(_) => {
        f.instruction(&Instruction::I32Const(ev_layout.total_bytes));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(6));
        f.instruction(&Instruction::I32Const(ev_layout.kind_and_size));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(v_num));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::F64Store(mem_f64(16)));
        f.instruction(&Instruction::LocalGet(6));
      }
      ShapeNode::String => {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Call(io + FN_RC_DUP));
        emit_ev_i32(&mut f, v_str, 0);
      }
      ShapeNode::Symbol => {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::Call(io + FN_RC_DUP));
        emit_ev_i32(&mut f, v_sym, 0);
      }
      ShapeNode::Tag => {
        let mut open = 0usize;
        for (tname, &tid) in &env.registry.tag_ids {
          let (addr, len) = env.registry.lookup_string(tname.as_bytes());
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(tid));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
          open += 1;
          f.instruction(&Instruction::I32Const(addr));
          f.instruction(&Instruction::I32Const(len));
          f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
          f.instruction(&Instruction::Else);
        }
        let (e_addr, e_len) = env.registry.lookup_string(b"");
        f.instruction(&Instruction::I32Const(e_addr));
        f.instruction(&Instruction::I32Const(e_len));
        f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
        for _ in 0..open {
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::LocalSet(5));
        emit_ev_i32(&mut f, v_tag, 5);
      }
      ShapeNode::Ref(inner) => {
        let inner_in = unwrap_schema_alias(spec.node_in_types[*inner].as_ref()).unwrap_or_else(|| spec.node_in_types[*inner].clone());
        let c_fn = lookup_map_encode_child_fn(spec, *inner, &ev_ty, env.registry)?;
        f.instruction(&Instruction::LocalGet(0));
        match wasm_val_type(inner_in.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(8))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(8))),
        };
        f.instruction(&Instruction::Call(c_fn));
      }
      ShapeNode::MapOption { inner, .. } => {
        let opt_layout = env
          .registry
          .lookup_enum_spec(None, in_ty.as_ref(), None)
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing Option layout"))?;
        let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
        let inner_in = unwrap_schema_alias(spec.node_in_types[*inner].as_ref()).unwrap_or_else(|| spec.node_in_types[*inner].clone());
        let c_fn = lookup_map_encode_child_fn(spec, *inner, &ev_ty, env.registry)?;
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Const(some_idx));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
        f.instruction(&Instruction::LocalGet(0));
        match wasm_val_type(inner_in.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
        };
        f.instruction(&Instruction::Call(c_fn));
        if option_needs_tagged_some(&spec.graph, *inner) {
          f.instruction(&Instruction::LocalSet(5));
          emit_wrap_tagged_some(&mut f, 5);
        }
        f.instruction(&Instruction::Else);
        emit_ev_nil(&mut f);
        f.instruction(&Instruction::End);
      }
      ShapeNode::List(inner) | ShapeNode::Set(inner) => {
        let is_set = matches!(node, ShapeNode::Set(_));
        let desc = if is_set { DESC_SET_HEAP } else { DESC_LIST_HEAP };
        let inner_in = unwrap_schema_alias(spec.node_in_types[*inner].as_ref()).unwrap_or_else(|| spec.node_in_types[*inner].clone());
        let in_elem_vt = wasm_val_type(inner_in.as_ref());
        let c_fn = lookup_map_encode_child_fn(spec, *inner, &ev_ty, env.registry)?;

        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const((16 << 16) | desc));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(12)));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));

        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          match in_elem_vt {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
          };
          f.instruction(&Instruction::Call(c_fn));
          f.instruction(&Instruction::LocalSet(5));

          if is_set {
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(8));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::Block(BlockType::Empty));
            f.instruction(&Instruction::Loop(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::BrIf(1));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Const(3));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::I32Load(mem_i32(16)));
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::Call(plan.fn_edn_eq));
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::LocalSet(8));
              f.instruction(&Instruction::Br(2));
              f.instruction(&Instruction::End);
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalSet(7));
              f.instruction(&Instruction::Br(0));
            }
            f.instruction(&Instruction::End);
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(8));
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
            f.instruction(&Instruction::Else);
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(desc));
            f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
            f.instruction(&Instruction::LocalTee(1));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(3));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
            f.instruction(&Instruction::End);
          } else {
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(desc));
            f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
            f.instruction(&Instruction::LocalTee(1));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(3));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
          }

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);

        emit_ev_i32(&mut f, if is_set { v_set } else { v_list }, 1);
      }
      ShapeNode::Tuple(slots) => {
        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const((16 << 16) | DESC_LIST_HEAP));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(12)));

        for (si, &snode) in slots.iter().enumerate() {
          let s_in = unwrap_schema_alias(spec.node_in_types[snode].as_ref()).unwrap_or_else(|| spec.node_in_types[snode].clone());
          let c_fn = lookup_map_encode_child_fn(spec, snode, &ev_ty, env.registry)?;
          f.instruction(&Instruction::LocalGet(0));
          match wasm_val_type(s_in.as_ref()) {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16 + (si as u64) * 8))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(16 + (si as u64) * 8))),
          };
          f.instruction(&Instruction::Call(c_fn));
          f.instruction(&Instruction::LocalSet(5));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
          f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
          f.instruction(&Instruction::LocalTee(1));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
        }
        emit_ev_i32(&mut f, v_list, 1);
      }
      ShapeNode::Map { key, value } => {
        let m_desc = map_desc_id(true, true);
        let k_in = unwrap_schema_alias(spec.node_in_types[*key].as_ref()).unwrap_or_else(|| spec.node_in_types[*key].clone());
        let v_in = unwrap_schema_alias(spec.node_in_types[*value].as_ref()).unwrap_or_else(|| spec.node_in_types[*value].clone());
        let k_fn = lookup_map_encode_child_fn(spec, *key, &ev_ty, env.registry)?;
        let v_fn = lookup_map_encode_child_fn(spec, *value, &ev_ty, env.registry)?;

        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const((16 << 16) | m_desc));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(12)));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Block(BlockType::Empty));
        f.instruction(&Instruction::Loop(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::BrIf(1));

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalTee(7));
          match wasm_val_type(k_in.as_ref()) {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
          };
          f.instruction(&Instruction::Call(k_fn));
          f.instruction(&Instruction::LocalSet(4));

          f.instruction(&Instruction::LocalGet(7));
          match wasm_val_type(v_in.as_ref()) {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(24))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(24))),
          };
          f.instruction(&Instruction::Call(v_fn));
          f.instruction(&Instruction::LocalSet(5));

          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Const(m_desc));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
          f.instruction(&Instruction::LocalTee(1));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(4));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalTee(7));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Store(mem_i32(16)));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Store(mem_i32(24)));

          f.instruction(&Instruction::LocalGet(3));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(3));
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
        emit_ev_i32(&mut f, v_map, 1);
      }
      ShapeNode::Struct { fields, .. } => {
        let m_desc = map_desc_id(true, true);
        let s_layout = env
          .registry
          .lookup_struct_spec(None, in_ty.as_ref(), None)
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing struct layout"))?;

        f.instruction(&Instruction::I32Const(16));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const((16 << 16) | m_desc));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(12)));

        for (fname, fnode) in fields {
          let layout_idx = s_layout
            .resolve_field_index(&EdnTag::new(fname.as_str()), None)
            .ok_or_else(|| PerceusCodegenError::new("$map_enc", format!("unknown struct field `{fname}`")))?;
          let offset = s_layout.field_offset(layout_idx);
          let (k_addr, k_len) = env.registry.lookup_string(fname.as_bytes());

          if let ShapeNode::MapOption { inner, .. } = spec.graph.nodes[*fnode] {
            let f_opt_ty = &s_layout.fields[layout_idx].ty;
            let opt_layout = env
              .registry
              .lookup_enum_spec(None, f_opt_ty.as_ref(), None)
              .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing Option field layout"))?;
            let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
            let inner_in = unwrap_schema_alias(spec.node_in_types[inner].as_ref()).unwrap_or_else(|| spec.node_in_types[inner].clone());
            let c_fn = lookup_map_encode_child_fn(spec, inner, &ev_ty, env.registry)?;

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(offset)));
            f.instruction(&Instruction::LocalTee(7));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::I32Const(some_idx));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              f.instruction(&Instruction::I32Const(k_addr));
              f.instruction(&Instruction::I32Const(k_len));
              f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
              f.instruction(&Instruction::LocalSet(4));
              emit_ev_i32(&mut f, v_tag, 4);
              f.instruction(&Instruction::LocalSet(4));

              f.instruction(&Instruction::LocalGet(7));
              match wasm_val_type(inner_in.as_ref()) {
                ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
                _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
              };
              f.instruction(&Instruction::Call(c_fn));
              f.instruction(&Instruction::LocalSet(5));
              if option_needs_tagged_some(&spec.graph, inner) {
                emit_wrap_tagged_some(&mut f, 5);
                f.instruction(&Instruction::LocalSet(5));
              }

              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::LocalSet(7));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Const(m_desc));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
              f.instruction(&Instruction::LocalTee(1));
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::I32Const(4));
              f.instruction(&Instruction::I32Shl);
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalTee(7));
              f.instruction(&Instruction::LocalGet(4));
              f.instruction(&Instruction::I32Store(mem_i32(16)));
              f.instruction(&Instruction::LocalGet(7));
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::I32Store(mem_i32(24)));
            }
            f.instruction(&Instruction::End);
          } else {
            let f_in = unwrap_schema_alias(spec.node_in_types[*fnode].as_ref()).unwrap_or_else(|| spec.node_in_types[*fnode].clone());
            let c_fn = lookup_map_encode_child_fn(spec, *fnode, &ev_ty, env.registry)?;

            f.instruction(&Instruction::I32Const(k_addr));
            f.instruction(&Instruction::I32Const(k_len));
            f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
            f.instruction(&Instruction::LocalSet(4));
            emit_ev_i32(&mut f, v_tag, 4);
            f.instruction(&Instruction::LocalSet(4));

            f.instruction(&Instruction::LocalGet(0));
            match wasm_val_type(f_in.as_ref()) {
              ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(offset))),
              _ => f.instruction(&Instruction::I32Load(mem_i32(offset))),
            };
            f.instruction(&Instruction::Call(c_fn));
            f.instruction(&Instruction::LocalSet(5));

            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Const(m_desc));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
            f.instruction(&Instruction::LocalTee(1));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(4));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalTee(7));
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Store(mem_i32(24)));
          }
        }
        emit_ev_i32(&mut f, v_map, 1);
      }
      ShapeNode::Enum { variants, .. } => {
        let e_layout = env
          .registry
          .lookup_enum_spec(None, in_ty.as_ref(), None)
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing enum layout"))?;
        if in_ty.is_option_type() {
          let some_idx = e_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
          let some_payload = variants
            .iter()
            .find(|(vn, _)| vn == "some")
            .and_then(|(_, ps)| ps.first().copied())
            .ok_or_else(|| PerceusCodegenError::new("$map_enc", "Option missing :some payload"))?;
          let p_in =
            unwrap_schema_alias(spec.node_in_types[some_payload].as_ref()).unwrap_or_else(|| spec.node_in_types[some_payload].clone());
          let c_fn = lookup_map_encode_child_fn(spec, some_payload, &ev_ty, env.registry)?;
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::I32Const(some_idx));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
          f.instruction(&Instruction::LocalGet(0));
          match wasm_val_type(p_in.as_ref()) {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
          };
          f.instruction(&Instruction::Call(c_fn));
          if option_needs_tagged_some(&spec.graph, some_payload) {
            f.instruction(&Instruction::LocalSet(5));
            emit_wrap_tagged_some(&mut f, 5);
          }
          f.instruction(&Instruction::Else);
          emit_ev_nil(&mut f);
          f.instruction(&Instruction::End);
        } else {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(2));
          let mut open = 0usize;
          for (vname, payloads) in variants {
            let v_idx = e_layout
              .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
              .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing enum variant"))? as i32;
            let (va, vl) = env.registry.lookup_string(vname.as_bytes());
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(v_idx));
            f.instruction(&Instruction::I32Eq);
            f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
            open += 1;
            if payloads.is_empty() {
              f.instruction(&Instruction::I32Const(va));
              f.instruction(&Instruction::I32Const(vl));
              f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
              f.instruction(&Instruction::LocalSet(5));
              emit_ev_i32(&mut f, v_str, 5);
            } else {
              f.instruction(&Instruction::I32Const(16));
              f.instruction(&Instruction::Call(io + FN_ALLOC));
              f.instruction(&Instruction::LocalTee(1));
              f.instruction(&Instruction::I32Const((16 << 16) | DESC_LIST_HEAP));
              f.instruction(&Instruction::I32Store(mem_i32(4)));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::I32Store(mem_i32(8)));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::I32Store(mem_i32(12)));

              f.instruction(&Instruction::I32Const(va));
              f.instruction(&Instruction::I32Const(vl));
              f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
              f.instruction(&Instruction::LocalSet(5));
              emit_ev_i32(&mut f, v_str, 5);
              f.instruction(&Instruction::LocalSet(5));

              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
              f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
              f.instruction(&Instruction::LocalTee(1));
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::I32Store(mem_i32(16)));

              for (pi, &pnode) in payloads.iter().enumerate() {
                let p_in = unwrap_schema_alias(spec.node_in_types[pnode].as_ref()).unwrap_or_else(|| spec.node_in_types[pnode].clone());
                let c_fn = lookup_map_encode_child_fn(spec, pnode, &ev_ty, env.registry)?;
                f.instruction(&Instruction::LocalGet(0));
                match wasm_val_type(p_in.as_ref()) {
                  ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(EnumLayout::payload_offset(pi)))),
                  _ => f.instruction(&Instruction::I32Load(mem_i32(EnumLayout::payload_offset(pi)))),
                };
                f.instruction(&Instruction::Call(c_fn));
                f.instruction(&Instruction::LocalSet(5));

                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(7));
                f.instruction(&Instruction::LocalGet(1));
                f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
                f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
                f.instruction(&Instruction::LocalTee(1));
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Const(3));
                f.instruction(&Instruction::I32Shl);
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalGet(5));
                f.instruction(&Instruction::I32Store(mem_i32(16)));
              }
              emit_ev_i32(&mut f, v_list, 1);
            }
            f.instruction(&Instruction::Else);
          }
          f.instruction(&Instruction::Unreachable);
          for _ in 0..open {
            f.instruction(&Instruction::End);
          }
        }
      }
      ShapeNode::Union { members, .. } => {
        emit_map_encode_union(&mut f, spec, members, &ev_ty, env)?;
      }
      _ => {
        return Err(PerceusCodegenError::new(
          "$map_enc",
          format!("E_WASM_TARGET: unsupported ShapeNode `{node:?}` when encoding to EdnValue"),
        ));
      }
    }
    f.instruction(&Instruction::End);
    return Ok(f);
  }

  // Concrete output type
  match node {
    ShapeNode::Nil | ShapeNode::Unit | ShapeNode::Bool | ShapeNode::Number | ShapeNode::Numeric(_) | ShapeNode::Tag => {
      f.instruction(&Instruction::LocalGet(0));
    }
    ShapeNode::String | ShapeNode::Symbol | ShapeNode::Buffer => {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::Call(io + FN_RC_DUP));
      f.instruction(&Instruction::LocalGet(0));
    }
    ShapeNode::Ref(inner) => {
      let CalcitTypeAnnotation::Ref(out_inner, _) = out_ty.as_ref() else {
        return Err(PerceusCodegenError::new("$map_enc", "expected Ref output"));
      };
      let inner_in = unwrap_schema_alias(spec.node_in_types[*inner].as_ref()).unwrap_or_else(|| spec.node_in_types[*inner].clone());
      let out_vt = wasm_val_type(out_inner.as_ref());
      let out_heap = classify_ownership(out_inner.as_ref()).is_heap_managed() && out_vt == ValType::I32;
      let desc_id = if out_heap { DESC_REF_HEAP } else { DESC_REF_SCALAR };
      let kind_and_size = (MIN_ALLOC_BYTES << 16) | (desc_id & 0xFFFF);
      let c_fn = lookup_map_encode_child_fn(spec, *inner, out_inner.as_ref(), env.registry)?;

      f.instruction(&Instruction::LocalGet(0));
      match wasm_val_type(inner_in.as_ref()) {
        ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(8))),
        _ => f.instruction(&Instruction::I32Load(mem_i32(8))),
      };
      f.instruction(&Instruction::Call(c_fn));
      match out_vt {
        ValType::F64 => f.instruction(&Instruction::LocalSet(v_f64)),
        _ => f.instruction(&Instruction::LocalSet(5)),
      };
      f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(1));
      f.instruction(&Instruction::I32Const(kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(1));
      match out_vt {
        ValType::F64 => {
          f.instruction(&Instruction::LocalGet(v_f64));
          f.instruction(&Instruction::F64Store(mem_f64(8)));
        }
        _ => {
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
        }
      }
      f.instruction(&Instruction::LocalGet(1));
    }
    ShapeNode::MapOption { inner, .. } => {
      if !out_ty.is_option_type() {
        return Err(PerceusCodegenError::new("$map_enc", "expected Option output"));
      }
      let in_opt_layout = env
        .registry
        .lookup_enum_spec(None, in_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing input Option layout"))?;
      let out_opt_layout = env
        .registry
        .lookup_enum_spec(None, out_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing output Option layout"))?;
      let in_some_idx = in_opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
      let out_some_idx = out_opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
      let out_none_idx = out_opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
      let applied = extract_applied_type_args(out_ty.as_ref());
      let out_inner = applied
        .first()
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "Option output missing inner type"))?;
      let out_vt = wasm_val_type(out_inner.as_ref());
      let inner_in = unwrap_schema_alias(spec.node_in_types[*inner].as_ref()).unwrap_or_else(|| spec.node_in_types[*inner].clone());
      let c_fn = lookup_map_encode_child_fn(spec, *inner, out_inner.as_ref(), env.registry)?;

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Const(in_some_idx));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
      {
        f.instruction(&Instruction::LocalGet(0));
        match wasm_val_type(inner_in.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
        };
        f.instruction(&Instruction::Call(c_fn));
        match out_vt {
          ValType::F64 => f.instruction(&Instruction::LocalSet(v_f64)),
          _ => f.instruction(&Instruction::LocalSet(5)),
        };
        f.instruction(&Instruction::I32Const(out_opt_layout.total_bytes));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const(out_opt_layout.kind_and_size));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(out_some_idx));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(1));
        match out_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(v_f64));
            f.instruction(&Instruction::F64Store(mem_f64(16)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
          }
        }
        f.instruction(&Instruction::LocalGet(1));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::I32Const(out_opt_layout.total_bytes));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const(out_opt_layout.kind_and_size));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(out_none_idx));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(1));
      }
      f.instruction(&Instruction::End);
    }
    ShapeNode::Struct { fields, .. } => {
      let (out_k, out_v) =
        extract_map_kv_types(out_ty.as_ref()).ok_or_else(|| PerceusCodegenError::new("$map_enc", "expected Map output for Struct"))?;
      let use_str_keys = match out_k.as_ref() {
        CalcitTypeAnnotation::Tag => false,
        CalcitTypeAnnotation::String => true,
        _ => {
          return Err(PerceusCodegenError::new(
            "$map_enc",
            format!("expected Tag or String map key for Struct encode-map-as, got `{out_k:?}`"),
          ));
        }
      };
      let v_vt = wasm_val_type(out_v.as_ref());
      let v_heap = classify_ownership(out_v.as_ref()).is_heap_managed() && v_vt == ValType::I32;
      let m_desc = map_desc_id(use_str_keys, v_heap);
      let s_layout = env
        .registry
        .lookup_struct_spec(None, in_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing struct layout"))?;

      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(1));
      f.instruction(&Instruction::I32Const((16 << 16) | m_desc));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      let emit_insert_struct_kv = |f: &mut Function, fname: &str| -> Result<(), PerceusCodegenError> {
        if use_str_keys {
          let (k_addr, k_len) = env.registry.lookup_string(fname.as_bytes());
          f.instruction(&Instruction::I32Const(k_addr));
          f.instruction(&Instruction::I32Const(k_len));
          f.instruction(&Instruction::Call(io + FN_STR_FROM_RODATA));
          f.instruction(&Instruction::LocalSet(4));
        }
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(m_desc));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(7));
        if use_str_keys {
          f.instruction(&Instruction::LocalGet(4));
        } else {
          let tag_id = *env
            .registry
            .tag_ids
            .get(fname)
            .ok_or_else(|| PerceusCodegenError::new("$map_enc", format!("missing tag id `:{fname}`")))?;
          f.instruction(&Instruction::I32Const(tag_id));
        }
        f.instruction(&Instruction::I32Store(mem_i32(16)));
        f.instruction(&Instruction::LocalGet(7));
        match v_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(v_f64));
            f.instruction(&Instruction::F64Store(mem_f64(24)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Store(mem_i32(24)));
          }
        }
        Ok(())
      };

      for (fname, fnode) in fields {
        let layout_idx = s_layout
          .resolve_field_index(&EdnTag::new(fname.as_str()), None)
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", format!("unknown struct field `{fname}`")))?;
        let offset = s_layout.field_offset(layout_idx);

        if let ShapeNode::MapOption { inner, .. } = spec.graph.nodes[*fnode] {
          let use_tagged_opt = is_nominal_named(out_v.as_ref(), "EdnValue") && option_needs_tagged_some(&spec.graph, inner);
          let f_opt_ty = &s_layout.fields[layout_idx].ty;
          let opt_layout = env
            .registry
            .lookup_enum_spec(None, f_opt_ty.as_ref(), None)
            .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing Option field layout"))?;
          let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
          let inner_in = unwrap_schema_alias(spec.node_in_types[inner].as_ref()).unwrap_or_else(|| spec.node_in_types[inner].clone());
          let child_target_node = if use_tagged_opt { *fnode } else { inner };
          let c_fn = lookup_map_encode_child_fn(spec, child_target_node, out_v.as_ref(), env.registry)?;

          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(offset)));
          f.instruction(&Instruction::LocalTee(7));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::I32Const(some_idx));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            if use_tagged_opt {
              f.instruction(&Instruction::LocalGet(7));
            } else {
              f.instruction(&Instruction::LocalGet(7));
              match wasm_val_type(inner_in.as_ref()) {
                ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
                _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
              };
            }
            f.instruction(&Instruction::Call(c_fn));
            match v_vt {
              ValType::F64 => f.instruction(&Instruction::LocalSet(v_f64)),
              _ => f.instruction(&Instruction::LocalSet(5)),
            };
            emit_insert_struct_kv(&mut f, fname.as_str())?;
          }
          f.instruction(&Instruction::End);
        } else {
          let f_in = unwrap_schema_alias(spec.node_in_types[*fnode].as_ref()).unwrap_or_else(|| spec.node_in_types[*fnode].clone());
          let c_fn = lookup_map_encode_child_fn(spec, *fnode, out_v.as_ref(), env.registry)?;

          f.instruction(&Instruction::LocalGet(0));
          match wasm_val_type(f_in.as_ref()) {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(offset))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(offset))),
          };
          f.instruction(&Instruction::Call(c_fn));
          match v_vt {
            ValType::F64 => f.instruction(&Instruction::LocalSet(v_f64)),
            _ => f.instruction(&Instruction::LocalSet(5)),
          };
          emit_insert_struct_kv(&mut f, fname.as_str())?;
        }
      }
      f.instruction(&Instruction::LocalGet(1));
    }
    ShapeNode::List(inner) | ShapeNode::Set(inner) => {
      let is_set = matches!(node, ShapeNode::Set(_));
      let out_elem = extract_list_elem_type(out_ty.as_ref())
        .or_else(|| extract_set_elem_type(out_ty.as_ref()))
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "expected List/Set output"))?;
      let out_vt = wasm_val_type(out_elem.as_ref());
      let out_heap = classify_ownership(out_elem.as_ref()).is_heap_managed() && out_vt == ValType::I32;
      let desc = match (is_set, out_heap) {
        (false, false) => DESC_LIST_SCALAR,
        (false, true) => DESC_LIST_HEAP,
        (true, false) => DESC_SET_SCALAR,
        (true, true) => DESC_SET_HEAP,
      };
      let inner_in = unwrap_schema_alias(spec.node_in_types[*inner].as_ref()).unwrap_or_else(|| spec.node_in_types[*inner].clone());
      let in_vt = wasm_val_type(inner_in.as_ref());
      let c_fn = lookup_map_encode_child_fn(spec, *inner, out_elem.as_ref(), env.registry)?;

      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(1));
      f.instruction(&Instruction::I32Const((16 << 16) | desc));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        match in_vt {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
        };
        f.instruction(&Instruction::Call(c_fn));
        match out_vt {
          ValType::F64 => f.instruction(&Instruction::LocalSet(v_f64)),
          _ => f.instruction(&Instruction::LocalSet(5)),
        };

        let emit_append = |f: &mut Function| {
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::I32Const(desc));
          f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
          f.instruction(&Instruction::LocalTee(1));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          match out_vt {
            ValType::F64 => {
              f.instruction(&Instruction::LocalGet(v_f64));
              f.instruction(&Instruction::F64Store(mem_f64(16)));
            }
            _ => {
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::I32Store(mem_i32(16)));
            }
          }
        };

        if is_set {
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(8));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::Block(BlockType::Empty));
          f.instruction(&Instruction::Loop(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::BrIf(1));

            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(3));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            match out_vt {
              ValType::F64 => {
                f.instruction(&Instruction::F64Load(mem_f64(16)));
                f.instruction(&Instruction::LocalGet(v_f64));
                f.instruction(&Instruction::F64Eq);
              }
              _ if out_heap => {
                f.instruction(&Instruction::I32Load(mem_i32(16)));
                f.instruction(&Instruction::LocalGet(5));
                f.instruction(&Instruction::Call(io + FN_DISPATCH_EQ_BORROW));
              }
              _ => {
                f.instruction(&Instruction::I32Load(mem_i32(16)));
                f.instruction(&Instruction::LocalGet(5));
                f.instruction(&Instruction::I32Eq);
              }
            }
            f.instruction(&Instruction::If(BlockType::Empty));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::LocalSet(8));
            f.instruction(&Instruction::Br(2));
            f.instruction(&Instruction::End);

            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::LocalSet(7));
            f.instruction(&Instruction::Br(0));
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::If(BlockType::Empty));
          if out_heap {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
          }
          f.instruction(&Instruction::Else);
          emit_append(&mut f);
          f.instruction(&Instruction::End);
        } else {
          emit_append(&mut f);
        }

        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::LocalGet(1));
    }
    ShapeNode::Map { key, value } => {
      let (out_k, out_v) =
        extract_map_kv_types(out_ty.as_ref()).ok_or_else(|| PerceusCodegenError::new("$map_enc", "expected Map output"))?;
      let k_vt = wasm_val_type(out_k.as_ref());
      let v_vt = wasm_val_type(out_v.as_ref());
      let k_heap = classify_ownership(out_k.as_ref()).is_heap_managed() && k_vt == ValType::I32;
      let v_heap = classify_ownership(out_v.as_ref()).is_heap_managed() && v_vt == ValType::I32;
      let m_desc = map_desc_id(k_heap, v_heap);
      let k_in = unwrap_schema_alias(spec.node_in_types[*key].as_ref()).unwrap_or_else(|| spec.node_in_types[*key].clone());
      let v_in = unwrap_schema_alias(spec.node_in_types[*value].as_ref()).unwrap_or_else(|| spec.node_in_types[*value].clone());
      let k_fn = lookup_map_encode_child_fn(spec, *key, out_k.as_ref(), env.registry)?;
      let v_fn = lookup_map_encode_child_fn(spec, *value, out_v.as_ref(), env.registry)?;

      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(1));
      f.instruction(&Instruction::I32Const((16 << 16) | m_desc));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(2));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(7));
        match wasm_val_type(k_in.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16))),
        };
        f.instruction(&Instruction::Call(k_fn));
        match k_vt {
          ValType::F64 => f.instruction(&Instruction::LocalSet(k_f64)),
          _ => f.instruction(&Instruction::LocalSet(4)),
        };

        f.instruction(&Instruction::LocalGet(7));
        match wasm_val_type(v_in.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(24))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(24))),
        };
        f.instruction(&Instruction::Call(v_fn));
        match v_vt {
          ValType::F64 => f.instruction(&Instruction::LocalSet(v_f64)),
          _ => f.instruction(&Instruction::LocalSet(5)),
        };

        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(m_desc));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(io + FN_MAP_PREPARE_INSERT));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(7));
        match k_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(k_f64));
            f.instruction(&Instruction::F64Store(mem_f64(16)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::I32Store(mem_i32(16)));
          }
        }
        f.instruction(&Instruction::LocalGet(7));
        match v_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(v_f64));
            f.instruction(&Instruction::F64Store(mem_f64(24)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::I32Store(mem_i32(24)));
          }
        }

        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(3));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::LocalGet(1));
    }
    ShapeNode::Tuple(slots) => {
      let CalcitTypeAnnotation::Tuple(out_slots) = out_ty.as_ref() else {
        return Err(PerceusCodegenError::new("$map_enc", "expected Tuple output"));
      };
      for (si, (&snode, out_s)) in slots.iter().zip(out_slots.iter()).enumerate() {
        let s_in = unwrap_schema_alias(spec.node_in_types[snode].as_ref()).unwrap_or_else(|| spec.node_in_types[snode].clone());
        let c_fn = lookup_map_encode_child_fn(spec, snode, out_s.as_ref(), env.registry)?;
        f.instruction(&Instruction::LocalGet(0));
        match wasm_val_type(s_in.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(16 + (si as u64) * 8))),
          _ => f.instruction(&Instruction::I32Load(mem_i32(16 + (si as u64) * 8))),
        };
        f.instruction(&Instruction::Call(c_fn));
        match wasm_val_type(out_s.as_ref()) {
          ValType::F64 => f.instruction(&Instruction::LocalSet(slot_f64_loc(si))),
          _ => f.instruction(&Instruction::LocalSet(slot_i32_loc(si))),
        };
      }
      let (total_bytes, kind_and_size) = if let Some(s_layout) = env.registry.lookup_struct_spec(None, out_ty.as_ref(), None) {
        (s_layout.total_bytes, s_layout.kind_and_size)
      } else {
        let any_heap = out_slots.iter().any(|st| classify_ownership(st.as_ref()).is_heap_managed());
        let desc = if any_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let tb = (16 + (slots.len() as i32) * 8).max(MIN_ALLOC_BYTES);
        let ks = (compute_header_size_tag(tb) << 16) | (desc & 0xFFFF);
        (tb, ks)
      };
      f.instruction(&Instruction::I32Const(total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(1));
      f.instruction(&Instruction::I32Const(kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(slots.len() as i32));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(slots.len() as i32));
      f.instruction(&Instruction::I32Store(mem_i32(12)));
      for (si, out_s) in out_slots.iter().enumerate() {
        f.instruction(&Instruction::LocalGet(1));
        match wasm_val_type(out_s.as_ref()) {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(slot_f64_loc(si)));
            f.instruction(&Instruction::F64Store(mem_f64(16 + (si as u64) * 8)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(slot_i32_loc(si)));
            f.instruction(&Instruction::I32Store(mem_i32(16 + (si as u64) * 8)));
          }
        }
      }
      f.instruction(&Instruction::LocalGet(1));
    }
    ShapeNode::Enum { variants, .. } => {
      let in_e_layout = env
        .registry
        .lookup_enum_spec(None, in_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing input Enum layout"))?;
      let out_e_layout = env
        .registry
        .lookup_enum_spec(None, out_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing output Enum layout"))?;
      let out_tmpl = env
        .registry
        .resolve_enum_template(None, out_ty.as_ref())
        .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing output Enum template"))?;
      let applied = extract_applied_type_args(out_ty.as_ref());
      let mut bindings = HashMap::new();
      for (g, a) in out_tmpl.generics.iter().zip(applied.iter()) {
        bindings.insert(g.clone(), a.clone());
      }
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(2));
      let mut open = 0usize;
      for (vname, payloads) in variants {
        let in_v_idx = in_e_layout
          .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing input Enum variant"))? as i32;
        let out_v_idx = out_e_layout
          .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing output Enum variant"))? as i32;
        let ov = out_tmpl
          .variants
          .iter()
          .find(|v| v.tag.ref_str() == vname.as_str())
          .ok_or_else(|| PerceusCodegenError::new("$map_enc", "missing output Enum variant template"))?;

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(in_v_idx));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
        open += 1;

        f.instruction(&Instruction::I32Const(out_e_layout.total_bytes));
        f.instruction(&Instruction::Call(io + FN_ALLOC));
        f.instruction(&Instruction::LocalTee(1));
        f.instruction(&Instruction::I32Const(out_e_layout.kind_and_size));
        f.instruction(&Instruction::I32Store(mem_i32(4)));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(out_v_idx));
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        for (pi, (&pnode, opt_ty)) in payloads.iter().zip(ov.payload_types.iter()).enumerate() {
          let out_p_ty = if bindings.is_empty() {
            opt_ty.clone()
          } else {
            opt_ty.substitute_type_vars(&bindings)
          };
          let p_in = unwrap_schema_alias(spec.node_in_types[pnode].as_ref()).unwrap_or_else(|| spec.node_in_types[pnode].clone());
          let c_fn = lookup_map_encode_child_fn(spec, pnode, out_p_ty.as_ref(), env.registry)?;
          f.instruction(&Instruction::LocalGet(0));
          match wasm_val_type(p_in.as_ref()) {
            ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(EnumLayout::payload_offset(pi)))),
            _ => f.instruction(&Instruction::I32Load(mem_i32(EnumLayout::payload_offset(pi)))),
          };
          f.instruction(&Instruction::Call(c_fn));
          match wasm_val_type(out_p_ty.as_ref()) {
            ValType::F64 => {
              f.instruction(&Instruction::LocalSet(v_f64));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(v_f64));
              f.instruction(&Instruction::F64Store(mem_f64(EnumLayout::payload_offset(pi))));
            }
            _ => {
              f.instruction(&Instruction::LocalSet(5));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::LocalGet(5));
              f.instruction(&Instruction::I32Store(mem_i32(EnumLayout::payload_offset(pi))));
            }
          }
        }
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Else);
      }
      f.instruction(&Instruction::Unreachable);
      for _ in 0..open {
        f.instruction(&Instruction::End);
      }
    }
    ShapeNode::Union { members, .. } => {
      emit_map_encode_union(&mut f, spec, members, out_ty.as_ref(), env)?;
    }
    _ => {
      return Err(PerceusCodegenError::new(
        "$map_enc",
        format!("E_WASM_TARGET: unsupported ShapeNode `{node:?}` for concrete output `{out_ty:?}`"),
      ));
    }
  }

  f.instruction(&Instruction::End);
  Ok(f)
}
