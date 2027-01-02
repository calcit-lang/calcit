//! Wire (`JsonValue` / `EdnValue`) decoding for structs, maps, enums, and tuples.

use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_LIST_HEAP, DESC_LIST_SCALAR, EnumLayout, FN_ALLOC, FN_FREE, FN_HAMT_ITER_INIT, FN_HAMT_ITER_NEXT, FN_HAMT_MAP_ASSOC,
  FN_RC_DROP, FN_RC_DUP, MIN_ALLOC_BYTES, PerceusCodegenError, classify_ownership, compute_header_size_tag, hamt_map_flags,
  hamt_slot_mode, map_desc_id, mem_f64, mem_i32, mem_i64, wasm_val_type,
};

use super::super::data_shape::{ShapeNode, emit_materialize_shape_default};
use super::super::edn_parse::emit_reject_decoded_key_collision;
use super::super::{MapShapeDecoderSpec, emit_box_scalar_for_union_out_box, emit_bytes_eq_const};
use super::{MapDecodeLocals, WireVariantIndices};

pub(super) fn emit_wire_composite_node(
  f: &mut Function,
  spec: &MapShapeDecoderSpec,
  node: &ShapeNode,
  node_ty: &Arc<CalcitTypeAnnotation>,
  env: &CompileEnv<'_>,
  variants: WireVariantIndices,
  locals: &MapDecodeLocals,
) -> Result<(), PerceusCodegenError> {
  let io = env.import_offset;
  let seen_local = |k: usize| locals.seen_local(k);
  let val_i32_local = |k: usize| locals.val_i32_local(k);
  let str_raw_local = |k: usize| locals.str_raw_local(k);
  let val_f64_local = |k: usize| locals.val_f64_local(k);
  let num_f64 = locals.num_f64;
  let matched_field = locals.matched_field;
  let WireVariantIndices {
    is_jv,
    v_str,
    v_tag_ev,
    v_arr,
    v_obj,
    ..
  } = variants;

  match node {
    ShapeNode::Struct {
      name, fields, defaults, ..
    } => {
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
        if !is_jv {
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(str_raw_local(fi)));
        }
      }

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::Call(io + FN_HAMT_ITER_INIT));
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(io + FN_HAMT_ITER_NEXT));
        f.instruction(&Instruction::LocalTee(9));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::BrIf(1));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(matched_field));

        // Entry key (`ep + 0`) and value (`ep + 8`) in HAMT `map = local 3`
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(8));

        // For EdnValue map, unwrap `:tag` / `:string` key string into `local 7`
        // and record `is_tag_key` in `local 2` (1 = `:tag`, 0 = `:string`).
        // Closed wire maps ignore unknown extra keys and prefer `:tag` over `:string` for the same field.
        if !is_jv {
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::LocalTee(9));
          f.instruction(&Instruction::I32Const(v_tag_ev));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::LocalSet(2));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Load(mem_i32(16)));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::Else);
          f.instruction(&Instruction::LocalGet(9));
          f.instruction(&Instruction::I32Const(v_str));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(2));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Load(mem_i32(16)));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::Else);
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(7));
          f.instruction(&Instruction::End);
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
            emit_bytes_eq_const(f, 9, 7, fname.as_bytes());
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              // For EdnValue maps, `:tag` keys always take precedence over `:string` fallback keys
              // regardless of HAMT hash iteration order: decode `:tag` values immediately, and buffer
              // `:string` raw `EdnValue` value pointers to decode after the loop only when `seen == 0`.
              if !is_jv {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::If(BlockType::Empty));
              }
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
                emit_cleanup_seen(f);
                f.instruction(&Instruction::LocalGet(5));
                f.instruction(&Instruction::Call(io + FN_FREE));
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
              }
              if !is_jv {
                f.instruction(&Instruction::Else);
                f.instruction(&Instruction::LocalGet(8));
                f.instruction(&Instruction::LocalSet(str_raw_local(fi)));
                f.instruction(&Instruction::End);
              }
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::LocalSet(matched_field));
            }
            f.instruction(&Instruction::End);
          }
        }
        f.instruction(&Instruction::End);

        if spec.strict_struct_fields {
          f.instruction(&Instruction::LocalGet(matched_field));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::If(BlockType::Empty));
          emit_cleanup_seen(f);
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::Call(io + FN_FREE));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);
        }

        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(io + FN_FREE));

      if !is_jv {
        for (fi, (_, fnode)) in fields.iter().enumerate() {
          let fvt = wasm_val_type(spec.node_types[*fnode].as_ref());
          f.instruction(&Instruction::LocalGet(seen_local(fi)));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::LocalGet(str_raw_local(fi)));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::I32And);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(str_raw_local(fi)));
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::Call(spec.node_fn_indices[*fnode]));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            emit_cleanup_seen(f);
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
          }
          f.instruction(&Instruction::End);
        }
      }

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
        } else if let Some(default_val) = defaults.get(fi).and_then(Option::as_ref) {
          emit_materialize_shape_default(
            f,
            default_val,
            &spec.graph.nodes[*fnode],
            &spec.node_types,
            env,
            io,
            9,
            val_i32_local(fi),
            val_f64_local(fi),
          )?;
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::LocalSet(seen_local(fi)));
        } else {
          emit_cleanup_seen(f);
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
      let k_mode = hamt_slot_mode(kt.as_ref());
      let m_flags = hamt_map_flags(kt.as_ref(), vt.as_ref());

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(v_obj));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalSet(3));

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

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::Call(io + FN_HAMT_ITER_INIT));
      f.instruction(&Instruction::LocalSet(5));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(io + FN_HAMT_ITER_NEXT));
        f.instruction(&Instruction::LocalTee(9));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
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
              emit_bytes_eq_const(f, 9, 7, tname.as_bytes());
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
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::Call(io + FN_FREE));
            f.instruction(&Instruction::LocalGet(6));
            f.instruction(&Instruction::Call(io + FN_RC_DROP));
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);
          } else {
            f.instruction(&Instruction::LocalGet(5));
            f.instruction(&Instruction::Call(io + FN_FREE));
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
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::Call(io + FN_FREE));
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
        emit_reject_decoded_key_collision(f, io, 6, 9, key_local, k_vt, k_mode, k_heap, Some(5));

        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::Call(spec.node_fn_indices[*value]));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        if k_heap {
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::Call(io + FN_RC_DROP));
        }
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::Call(io + FN_FREE));
        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::Call(io + FN_RC_DROP));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(6));
        f.instruction(&Instruction::I32Const(m_desc));
        match k_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(num_f64));
            f.instruction(&Instruction::I64ReinterpretF64);
          }
          _ => {
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::I64ExtendI32U);
          }
        }
        match v_vt {
          ValType::F64 => {
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I64Load(mem_i64(8)));
          }
          _ => {
            f.instruction(&Instruction::LocalGet(1));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::I64ExtendI32U);
          }
        }
        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(m_flags));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Call(io + FN_HAMT_MAP_ASSOC));
        f.instruction(&Instruction::LocalSet(6));

        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::Call(io + FN_FREE));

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
          emit_bytes_eq_const(f, 7, 4, vname.as_bytes());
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
          emit_bytes_eq_const(f, 7, 8, vname.as_bytes());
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
            f.instruction(&Instruction::I64ExtendI32U);
            f.instruction(&Instruction::I64Store(mem_f64(16 + (si as u64) * 8)));
          }
        }
      }
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }

    ShapeNode::Union { members, .. } => {
      for &m_idx in members {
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
    }

    _ => unreachable!(),
  }
  Ok(())
}
