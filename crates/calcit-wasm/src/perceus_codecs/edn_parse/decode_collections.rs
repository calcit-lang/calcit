//! List, Set, Tuple, and Map arms of monomorphized Cirru EDN decoding.

use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  DESC_LIST_HEAP, DESC_LIST_SCALAR, DESC_SET_HEAP, DESC_SET_SCALAR, FN_ALLOC, FN_HAMT_MAP_ASSOC, FN_HAMT_SET_CONTAINS,
  FN_HAMT_SET_INCLUDE, FN_HAMT_VAL_HASH, FN_LIST_PREPARE_APPEND, FN_RC_DROP, MIN_ALLOC_BYTES, PerceusCodegenError, classify_ownership,
  compute_header_size_tag, hamt_map_flags, hamt_slot_mode, map_desc_id, mem_f64, mem_i32, mem_i64, wasm_val_type,
};

use super::super::cirru_parse::emit_cirru_load_leaf_ptr_len;
use super::super::data_shape::ShapeNode;
use super::super::emit_bytes_eq_const;
use super::EdnDecodeNodeCtx;
use super::entry::emit_reject_decoded_key_collision;

pub(super) fn emit_decode_collection(
  f: &mut Function,
  ctx: &EdnDecodeNodeCtx<'_>,
  node: &ShapeNode,
) -> Result<(), PerceusCodegenError> {
  let EdnDecodeNodeCtx {
    plan,
    spec,
    node_ty,
    env,
    io,
    num_f64,
    ..
  } = *ctx;
  let val_i32_local = |k: usize| ctx.val_i32_local(k);
  let val_f64_local = |k: usize| ctx.val_f64_local(k);

  match node {
    ShapeNode::List(inner) | ShapeNode::Set(inner) => {
      let is_set = matches!(node, ShapeNode::Set(_));
      let nominal_set = is_set && spec.graph.contains_record(*inner);
      let head_lit = if is_set { b"#{}".as_slice() } else { b"[]".as_slice() };
      let inner_ty = &spec.node_types[*inner];
      let inner_vt = wasm_val_type(inner_ty.as_ref());
      let inner_heap = classify_ownership(inner_ty.as_ref()).is_heap_managed() && inner_vt == ValType::I32;
      let desc_id = match (is_set, inner_heap) {
        (false, false) => DESC_LIST_SCALAR,
        (false, true) => DESC_LIST_HEAP,
        (true, false) => DESC_SET_SCALAR,
        (true, true) => DESC_SET_HEAP,
      };

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(4097));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      emit_bytes_eq_const(f, 5, 6, head_lit);
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const((16 << 16) | (desc_id & 0xFFFF)));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::LocalSet(9));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(spec.node_fn_indices[*inner]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        if !is_set {
          // Record failing element index (`local 9 - 1`) in out_box error path stack (`local 2`, offset 24/28).
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Load(mem_i32(24)));
          f.instruction(&Instruction::LocalTee(12));
          f.instruction(&Instruction::I32Const(15));
          f.instruction(&Instruction::I32LtS);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::I32Store(mem_i32(28)));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Store(mem_i32(24)));
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        if is_set {
          let inner_mode = hamt_slot_mode(inner_ty.as_ref());
          let push_out_bits = |f: &mut Function| match inner_vt {
            ValType::F64 => {
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I64Load(mem_i64(8)));
            }
            _ => {
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::I64ExtendI32U);
            }
          };

          push_out_bits(f);
          f.instruction(&Instruction::I32Const(inner_mode));
          f.instruction(&Instruction::Call(io + FN_HAMT_VAL_HASH));
          f.instruction(&Instruction::LocalSet(13));

          if nominal_set {
            // Plain repeated members are removed by the source EDN set.
            // Distinct record forms that collide after decoding are shape errors.
            f.instruction(&Instruction::LocalGet(11));
            push_out_bits(f);
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::I32Const(inner_mode));
            f.instruction(&Instruction::Call(io + FN_HAMT_SET_CONTAINS));
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              if inner_heap {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::Call(io + FN_RC_DROP));
              }
              // Check whether any previously decoded source member `1..local 9` has identical raw Cirru form.
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::LocalSet(12));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::LocalSet(15));
              f.instruction(&Instruction::Block(BlockType::Empty));
              f.instruction(&Instruction::Loop(BlockType::Empty));
              {
                f.instruction(&Instruction::LocalGet(12));
                f.instruction(&Instruction::LocalGet(9));
                f.instruction(&Instruction::I32GeU);
                f.instruction(&Instruction::BrIf(1));

                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::LocalGet(0));
                f.instruction(&Instruction::I32Load(mem_i32(20)));
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::LocalGet(12));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::I32Const(2));
                f.instruction(&Instruction::I32Shl);
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalGet(10));
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::Call(plan.fn_cirru_same_form));
                f.instruction(&Instruction::LocalTee(15));
                f.instruction(&Instruction::BrIf(1));

                f.instruction(&Instruction::LocalGet(12));
                f.instruction(&Instruction::I32Const(1));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalSet(12));
                f.instruction(&Instruction::Br(0));
              }
              f.instruction(&Instruction::End);
              f.instruction(&Instruction::End);

              f.instruction(&Instruction::LocalGet(15));
              f.instruction(&Instruction::I32Eqz);
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::LocalGet(11));
              f.instruction(&Instruction::Call(io + FN_RC_DROP));
              f.instruction(&Instruction::I32Const(0));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);

              f.instruction(&Instruction::LocalGet(9));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Add);
              f.instruction(&Instruction::LocalSet(9));
              f.instruction(&Instruction::Br(1));
            }
            f.instruction(&Instruction::End);
          }

          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(desc_id));
          push_out_bits(f);
          f.instruction(&Instruction::LocalGet(13));
          f.instruction(&Instruction::I32Const(inner_mode));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Call(io + FN_HAMT_SET_INCLUDE));
          f.instruction(&Instruction::LocalSet(11));
        } else {
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalSet(13));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(desc_id));
          f.instruction(&Instruction::Call(io + FN_LIST_PREPARE_APPEND));
          f.instruction(&Instruction::LocalTee(11));
          f.instruction(&Instruction::LocalGet(13));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          match inner_vt {
            ValType::F64 => {
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::F64Load(mem_f64(8)));
              f.instruction(&Instruction::F64Store(mem_f64(16)));
            }
            _ => {
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I32Load(mem_i32(8)));
              f.instruction(&Instruction::I64ExtendI32U);
              f.instruction(&Instruction::I64Store(mem_f64(16)));
            }
          }
        }

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::Tuple(slots) => {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::I32Const((1 + slots.len()) as i32));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      emit_bytes_eq_const(f, 5, 6, b"[]");
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      for (si, &snode) in slots.iter().enumerate() {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const((1 + si) as i32));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::LocalGet(2));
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
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::F64Load(mem_f64(8)));
            f.instruction(&Instruction::LocalSet(val_f64_local(si)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(2));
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
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const(kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(slots.len() as i32));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(slots.len() as i32));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      for (si, &snode) in slots.iter().enumerate() {
        f.instruction(&Instruction::LocalGet(11));
        match wasm_val_type(spec.node_types[snode].as_ref()) {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(val_f64_local(si)));
            f.instruction(&Instruction::F64Store(mem_f64(16 + (si as u64) * 8)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(val_i32_local(si)));
            f.instruction(&Instruction::I64ExtendI32U);
            f.instruction(&Instruction::I64Store(mem_f64(16 + (si as u64) * 8)));
          }
        }
      }
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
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
      let k_mode = hamt_slot_mode(kt.as_ref());
      let m_flags = hamt_map_flags(kt.as_ref(), vt.as_ref());

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(2049));
      f.instruction(&Instruction::I32GtU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(10));
      emit_cirru_load_leaf_ptr_len(f, 0, 10, 14, 4, 5, 6);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
      emit_bytes_eq_const(f, 5, 6, b"{}");
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const((16 << 16) | (m_desc & 0xFFFF)));
      f.instruction(&Instruction::I32Store(mem_i32(4)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::I32Store(mem_i32(12)));

      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::LocalSet(9));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(10));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(10));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(14));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Ne);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        for local in [0, 7, 8, 9, 2] {
          f.instruction(&Instruction::LocalGet(local));
        }
        f.instruction(&Instruction::Call(plan.fn_cirru_has_later_key));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(1));
        f.instruction(&Instruction::End);

        // Decode key
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(spec.node_fn_indices[*key]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);
        match k_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::F64Load(mem_f64(8)));
            f.instruction(&Instruction::LocalSet(num_f64));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(12));
          }
        }

        let key_local = if k_vt == ValType::F64 { num_f64 } else { 12 };
        emit_reject_decoded_key_collision(f, io, 11, 13, key_local, k_vt, k_mode, k_heap, None);

        // Decode val
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::Call(spec.node_fn_indices[*value]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        if k_heap {
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::Call(io + FN_RC_DROP));
        }
        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(11));
        f.instruction(&Instruction::I32Const(m_desc));
        match k_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(num_f64));
            f.instruction(&Instruction::I64ReinterpretF64);
          }
          _ => {
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I64ExtendI32U);
          }
        }
        match v_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I64Load(mem_i64(8)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::I64ExtendI32U);
          }
        }
        f.instruction(&Instruction::LocalGet(13));
        f.instruction(&Instruction::I32Const(m_flags));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(io + FN_HAMT_MAP_ASSOC));
        f.instruction(&Instruction::LocalSet(11));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    _ => unreachable!("non-collection node dispatched to emit_decode_collection"),
  }
  Ok(())
}
