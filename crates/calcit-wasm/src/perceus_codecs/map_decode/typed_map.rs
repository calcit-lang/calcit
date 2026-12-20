//! `TypedMap` decoding for structs, maps, options, and pass-through/refined values.

use std::sync::Arc;

use calcit_core::calcit::CalcitTypeAnnotation;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  CompileEnv, DESC_ANY, DESC_BUFFER, DESC_LIST_HEAP, DESC_LIST_SCALAR, DESC_MAP_HH, DESC_MAP_SS, DESC_SET_HEAP, DESC_SET_SCALAR,
  DESC_STRING, DESC_SYMBOL, FN_ALLOC, FN_DISPATCH_EQ_BORROW, FN_MAP_PREPARE_INSERT, FN_RC_DROP, FN_RC_DUP, PerceusCodegenError,
  classify_ownership, extract_list_elem_type, extract_map_kv_types, map_desc_id, mem_f64, mem_i32, resolve_union_def, wasm_val_type,
};

use super::super::data_shape::{ShapeNode, emit_materialize_shape_default};
use super::super::edn_parse::emit_validate_numeric_refinement;
use super::super::plan::option_needs_tagged_some;
use super::super::{CodecModulePlan, MapShapeDecoderSpec, emit_box_scalar_for_union_out_box, emit_bytes_eq_const, is_nominal_named};
use super::{MapDecodeLocals, lookup_any_id_in_registry};

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_typed_map_node(
  f: &mut Function,
  plan: &CodecModulePlan,
  spec: &MapShapeDecoderSpec,
  node_idx: usize,
  node: &ShapeNode,
  node_ty: &Arc<CalcitTypeAnnotation>,
  key_ty: &Arc<CalcitTypeAnnotation>,
  val_ty: &Arc<CalcitTypeAnnotation>,
  env: &CompileEnv<'_>,
  locals: &MapDecodeLocals,
) -> Result<(), PerceusCodegenError> {
  let io = env.import_offset;
  let seen_local = |k: usize| locals.seen_local(k);
  let val_i32_local = |k: usize| locals.val_i32_local(k);
  let val_f64_local = |k: usize| locals.val_f64_local(k);
  let num_f64 = locals.num_f64;
  let matched_field = locals.matched_field;

  if node_idx == spec.graph.root {
    match node {
      ShapeNode::Struct {
        name, fields, defaults, ..
      } => {
        let s_layout = env
          .registry
          .lookup_struct_spec(None, node_ty.as_ref(), None)
          .ok_or_else(|| PerceusCodegenError::new("$map_dec", format!("missing struct layout for `{name}`")))?;
        let val_vt = wasm_val_type(val_ty.as_ref());
        let key_is_str = matches!(key_ty.as_ref(), CalcitTypeAnnotation::String);
        let key_is_tag = matches!(key_ty.as_ref(), CalcitTypeAnnotation::Tag);
        let key_is_any = matches!(key_ty.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic);
        let any_tag_id = key_is_any.then(|| lookup_any_id_in_registry(env.registry, "tag")).flatten();
        let any_str_id = key_is_any.then(|| lookup_any_id_in_registry(env.registry, "string")).flatten();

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
              emit_bytes_eq_const(f, 2, 3, fname.as_bytes());
            } else if key_is_any {
              // Key in `local 7` is a `DESC_ANY` box (`+8 = type_tag_id`, `+16 = payload`).
              f.instruction(&Instruction::I32Const(0));
              if let Some(tid_any) = any_tag_id
                && let Some(&tid) = env.registry.tag_ids.get(fname.as_str())
              {
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::I32Const(tid_any));
                f.instruction(&Instruction::I32Eq);
                f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Load(mem_i32(16)));
                f.instruction(&Instruction::I32Const(tid));
                f.instruction(&Instruction::I32Eq);
                f.instruction(&Instruction::Else);
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::End);
                f.instruction(&Instruction::I32Or);
              }
              if let Some(sid_any) = any_str_id {
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::I32Const(sid_any));
                f.instruction(&Instruction::I32Eq);
                f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
                f.instruction(&Instruction::LocalGet(7));
                f.instruction(&Instruction::I32Load(mem_i32(16)));
                f.instruction(&Instruction::LocalTee(3));
                f.instruction(&Instruction::I32Const(12));
                f.instruction(&Instruction::I32Add);
                f.instruction(&Instruction::LocalSet(2));
                f.instruction(&Instruction::LocalGet(3));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(3));
                emit_bytes_eq_const(f, 2, 3, fname.as_bytes());
                f.instruction(&Instruction::Else);
                f.instruction(&Instruction::I32Const(0));
                f.instruction(&Instruction::End);
                f.instruction(&Instruction::I32Or);
              }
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

              let field_decode_fn = spec
                .child_node_decoders
                .get(fnode)
                .and_then(|ck| plan.map_decoders.get(ck))
                .map(|cs| cs.node_fn_indices[cs.graph.root])
                .unwrap_or(spec.node_fn_indices[*fnode]);
              f.instruction(&Instruction::LocalGet(9));
              match val_vt {
                ValType::F64 => f.instruction(&Instruction::F64Load(mem_f64(24))),
                _ => f.instruction(&Instruction::I32Load(mem_i32(24))),
              };
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::Call(field_decode_fn));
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
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::LocalSet(matched_field));
            }
            f.instruction(&Instruction::End);
          }

          f.instruction(&Instruction::LocalGet(matched_field));
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::If(BlockType::Empty));
          emit_cleanup_seen(f);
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
          let same_k = matches!(key_ty.as_ref(), CalcitTypeAnnotation::Never)
            || env.registry.monomorphized_type_key(key_ty.as_ref(), 0) == env.registry.monomorphized_type_key(out_kt.as_ref(), 0);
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
                  f.instruction(&Instruction::I64ExtendI32U);
                  f.instruction(&Instruction::I64Store(mem_f64(16)));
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
                  f.instruction(&Instruction::I64ExtendI32U);
                  f.instruction(&Instruction::I64Store(mem_f64(24)));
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
      ShapeNode::Union { .. } => {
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
      let nil_id = matches!(val_ty.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic)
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
    } else if let ShapeNode::Union { members, .. } = node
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
    } else if resolve_union_def(val_ty.as_ref()).is_some() {
      // Runtime-tagged union value (`local 0` is a heap ptr: `DESC_ANY` for boxed scalars,
      // or direct heap descriptor for Strings/Symbols/Buffers/Lists/Sets/Maps/Structs/Enums).
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(4)));
      f.instruction(&Instruction::I32Const(0xFFFF));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::LocalSet(2));

      if classify_ownership(node_ty.as_ref()).is_scalar() {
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
        if matching_ids.is_empty() {
          f.instruction(&Instruction::I32Const(0));
        } else {
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(DESC_ANY));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(3));
            f.instruction(&Instruction::I32Const(0));
            for mid in matching_ids {
              f.instruction(&Instruction::LocalGet(3));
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
                    emit_validate_numeric_refinement(f, *kind, num_f64);
                  }
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(num_f64));
                  f.instruction(&Instruction::F64Store(mem_f64(8)));
                }
                _ => {
                  f.instruction(&Instruction::LocalGet(1));
                  f.instruction(&Instruction::LocalGet(0));
                  f.instruction(&Instruction::I32Load(mem_i32(16)));
                  f.instruction(&Instruction::I32Store(mem_i32(8)));
                }
              }
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::Return);
            }
            f.instruction(&Instruction::End);
          }
          f.instruction(&Instruction::End);
          f.instruction(&Instruction::I32Const(0));
        }
      } else {
        // 1. Try pre-registered child decoders for composite union members (Map, List, JsonValue, EdnValue).
        if let Some(entries) = spec.child_union_val_decoders.get(&node_idx) {
          for (member_ty, ck) in entries {
            let Some(child_spec) = plan.map_decoders.get(ck) else {
              continue;
            };
            let matched = if extract_map_kv_types(member_ty.as_ref()).is_some() {
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I32Const(DESC_MAP_SS));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I32Const(DESC_MAP_HH));
              f.instruction(&Instruction::I32LeU);
              f.instruction(&Instruction::I32And);
              true
            } else if extract_list_elem_type(member_ty.as_ref()).is_some() {
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I32Const(DESC_LIST_SCALAR));
              f.instruction(&Instruction::I32GeU);
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
              f.instruction(&Instruction::I32LeU);
              f.instruction(&Instruction::I32And);
              true
            } else if let Some(e) = env.registry.lookup_enum_spec(None, member_ty.as_ref(), None) {
              f.instruction(&Instruction::LocalGet(2));
              f.instruction(&Instruction::I32Const(e.desc_id));
              f.instruction(&Instruction::I32Eq);
              true
            } else {
              false
            };
            if matched {
              f.instruction(&Instruction::If(BlockType::Empty));
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::LocalGet(1));
              f.instruction(&Instruction::Call(child_spec.node_fn_indices[child_spec.graph.root]));
              f.instruction(&Instruction::Return);
              f.instruction(&Instruction::End);
            }
          }
        }
        // 2. Direct heap-value pass-through when the union member matches the target type.
        let direct_desc = match node {
          ShapeNode::String => Some((DESC_STRING, DESC_STRING)),
          ShapeNode::Symbol => Some((DESC_SYMBOL, DESC_SYMBOL)),
          ShapeNode::Buffer => Some((DESC_BUFFER, DESC_BUFFER)),
          ShapeNode::Set(_) => Some((DESC_SET_SCALAR, DESC_SET_HEAP)),
          ShapeNode::Struct { .. } => env
            .registry
            .lookup_struct_spec(None, node_ty.as_ref(), None)
            .map(|s| (s.desc_id, s.desc_id)),
          ShapeNode::Enum { .. } => env
            .registry
            .lookup_enum_spec(None, node_ty.as_ref(), None)
            .map(|e| (e.desc_id, e.desc_id)),
          _ => None,
        };
        if let Some((lo, hi)) = direct_desc {
          if lo == hi {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(lo));
            f.instruction(&Instruction::I32Eq);
          } else {
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(lo));
            f.instruction(&Instruction::I32GeU);
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Const(hi));
            f.instruction(&Instruction::I32LeU);
            f.instruction(&Instruction::I32And);
          }
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::Call(io + FN_RC_DUP));
          f.instruction(&Instruction::LocalGet(1));
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::I32Const(0));
      }
    } else if matches!(val_ty.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic) {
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
                emit_validate_numeric_refinement(f, *kind, num_f64);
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
    } else {
      f.instruction(&Instruction::I32Const(0));
    }
  }

  Ok(())
}
