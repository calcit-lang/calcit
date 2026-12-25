//! Call-site dispatchers from `perceus_codegen` into Perceus codec helpers.

use std::sync::Arc;

use calcit_core::calcit::{CalcitNumericRefinement, CalcitProc, CalcitTypeAnnotation};
use calcit_core::perceus_rc::{PerceusExpr, PerceusExprKind};
use calcit_core::typed_ir::TypedLiteral;
use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Ieee64, Instruction, ValType};

use crate::perceus_codegen::{
  DESC_LIST_HEAP, EnumLayout, FN_ALLOC, FN_RC_DROP, FN_RC_DUP, FN_STR_FROM_RODATA, PerceusCodegenError, PerceusWasmCtx,
  classify_ownership, effective_ownership, extract_applied_type_args, extract_list_elem_type, mem_i32, unwrap_schema_alias,
  wasm_val_type,
};

use super::data_shape::{ShapeNode, parse_shape_graph_json};
use super::plan::{classify_map_decode_input, json_serializer_key, map_encoder_spec_key, static_check_typed_value_against_shape};
use super::string_builder::SB_FAILED_OFFSET;
use super::{cirru_node_list_type, is_nominal_named, result_str_err_type};

fn emit_cg_numeric_refinement_fits(cg: &mut PerceusWasmCtx<'_>, kind: CalcitNumericRefinement, val_f64: u32) {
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
    Float64 => {
      cg.emit(Instruction::I32Const(1));
      return;
    }
    Float32 => {
      cg.emit(Instruction::LocalGet(val_f64));
      cg.emit(Instruction::LocalGet(val_f64));
      cg.emit(Instruction::F64Eq);
      cg.emit(Instruction::LocalGet(val_f64));
      cg.emit(Instruction::F64Abs);
      cg.emit(Instruction::F64Const(Ieee64::from(f32::MAX as f64)));
      cg.emit(Instruction::F64Le);
      cg.emit(Instruction::I32And);
      return;
    }
  };
  // Finite, integer, and within [min, max].
  cg.emit(Instruction::LocalGet(val_f64));
  cg.emit(Instruction::LocalGet(val_f64));
  cg.emit(Instruction::F64Trunc);
  cg.emit(Instruction::F64Eq);
  cg.emit(Instruction::LocalGet(val_f64));
  cg.emit(Instruction::F64Const(Ieee64::from(min)));
  cg.emit(Instruction::F64Ge);
  cg.emit(Instruction::I32And);
  cg.emit(Instruction::LocalGet(val_f64));
  cg.emit(Instruction::F64Const(Ieee64::from(max)));
  cg.emit(Instruction::F64Le);
  cg.emit(Instruction::I32And);
  if matches!(kind, Char) {
    // Reject UTF-16 surrogate code points 0xD800..=0xDFFF.
    cg.emit(Instruction::LocalGet(val_f64));
    cg.emit(Instruction::F64Const(Ieee64::from(0xD800 as f64)));
    cg.emit(Instruction::F64Lt);
    cg.emit(Instruction::LocalGet(val_f64));
    cg.emit(Instruction::F64Const(Ieee64::from(0xDFFF as f64)));
    cg.emit(Instruction::F64Gt);
    cg.emit(Instruction::I32Or);
    cg.emit(Instruction::I32And);
  }
}

fn emit_static_try_decode_map_as(
  cg: &mut PerceusWasmCtx<'_>,
  expr_ty: &CalcitTypeAnnotation,
  input_arg: &PerceusExpr,
  in_eff: &CalcitTypeAnnotation,
  shape_json: &str,
  unwrap_or_trap: bool,
) -> Result<(), PerceusCodegenError> {
  let graph = parse_shape_graph_json(shape_json).map_err(|msg| PerceusCodegenError::new(cg.owner, msg))?;
  let check_res = static_check_typed_value_against_shape(in_eff, &graph, graph.root, "$");
  let res_layout_info = if unwrap_or_trap {
    None
  } else {
    let r_layout = cg.resolve_enum_layout(None, expr_ty, None)?.clone();
    let ok_idx = r_layout
      .resolve_variant_index(&EdnTag::new("ok"), None)
      .ok_or_else(|| PerceusCodegenError::new(cg.owner, "Result layout missing `:ok`"))?;
    let err_idx = r_layout
      .resolve_variant_index(&EdnTag::new("err"), None)
      .ok_or_else(|| PerceusCodegenError::new(cg.owner, "Result layout missing `:err`"))?;
    Some((r_layout, ok_idx, err_idx))
  };
  match check_res {
    Ok(()) => {
      let ok_ty = if unwrap_or_trap {
        Some(Arc::new(expr_ty.clone()))
      } else {
        extract_applied_type_args(expr_ty).into_iter().next()
      };
      if let ShapeNode::Numeric(kind) = &graph.nodes[graph.root] {
        let num_tmp = cg.alloc_local(ValType::F64);
        cg.emit_expr(input_arg)?;
        cg.emit(Instruction::LocalSet(num_tmp));
        emit_cg_numeric_refinement_fits(cg, *kind, num_tmp);
        if let Some((r_layout, ok_idx, err_idx)) = res_layout_info {
          cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
          cg.block_depth += 1;
          {
            let ptr = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::I32Const(r_layout.total_bytes));
            cg.emit(Instruction::Call(FN_ALLOC));
            cg.emit(Instruction::LocalTee(ptr));
            cg.emit(Instruction::I32Const(r_layout.kind_and_size));
            cg.emit(Instruction::I32Store(mem_i32(4)));
            cg.emit(Instruction::LocalGet(ptr));
            cg.emit(Instruction::I32Const(ok_idx as i32));
            cg.emit(Instruction::I32Store(mem_i32(8)));
            cg.emit(Instruction::LocalGet(ptr));
            cg.emit(Instruction::LocalGet(num_tmp));
            cg.emit_store_slot(EnumLayout::payload_offset(0), ValType::F64);
            cg.emit(Instruction::LocalGet(ptr));
          }
          cg.emit(Instruction::Else);
          {
            let msg = format!("decode-map-as failed at $: number does not fit {}", kind.tag_name());
            let (addr, len) = cg.registry.lookup_string(msg.as_bytes());
            let msg_tmp = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::I32Const(addr));
            cg.emit(Instruction::I32Const(len));
            cg.emit(Instruction::Call(FN_STR_FROM_RODATA));
            cg.emit(Instruction::LocalSet(msg_tmp));
            let ptr = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::I32Const(r_layout.total_bytes));
            cg.emit(Instruction::Call(FN_ALLOC));
            cg.emit(Instruction::LocalTee(ptr));
            cg.emit(Instruction::I32Const(r_layout.kind_and_size));
            cg.emit(Instruction::I32Store(mem_i32(4)));
            cg.emit(Instruction::LocalGet(ptr));
            cg.emit(Instruction::I32Const(err_idx as i32));
            cg.emit(Instruction::I32Store(mem_i32(8)));
            cg.emit(Instruction::LocalGet(ptr));
            cg.emit(Instruction::LocalGet(msg_tmp));
            cg.emit_store_slot(EnumLayout::payload_offset(0), ValType::I32);
            cg.emit(Instruction::LocalGet(ptr));
          }
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
        } else {
          cg.emit(Instruction::I32Eqz);
          cg.emit(Instruction::If(BlockType::Empty));
          cg.block_depth += 1;
          cg.emit(Instruction::Unreachable);
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
          cg.emit(Instruction::LocalGet(num_tmp));
        }
        return Ok(());
      }
      let wraps_list_to_option = if let (Some(in_elem), Some(out_elem)) = (
        extract_list_elem_type(in_eff),
        ok_ty.as_ref().and_then(|t| extract_list_elem_type(t.as_ref())),
      ) && out_elem.is_option_type()
        && !in_elem.is_option_type()
      {
        Some((in_elem, out_elem))
      } else {
        None
      };
      let wraps_direct_option = if let Some(out_t) = ok_ty.as_ref()
        && out_t.is_option_type()
        && !in_eff.is_option_type()
      {
        Some(out_t.clone())
      } else {
        None
      };
      let ok_vt = if let Some((ref r_layout, ok_idx, _)) = res_layout_info {
        r_layout
          .variants
          .get(ok_idx)
          .and_then(|v| v.payloads.first().map(|(vt, _)| *vt))
          .unwrap_or_else(|| wasm_val_type(in_eff))
      } else {
        wasm_val_type(expr_ty)
      };
      let val_tmp = cg.alloc_local(ok_vt);
      if let Some((in_elem, out_elem)) = wraps_list_to_option {
        let opt_layout = cg.resolve_enum_layout(None, out_elem.as_ref(), None)?.clone();
        let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(0) as i32;
        let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(1) as i32;
        let opt_inner = extract_applied_type_args(out_elem.as_ref()).into_iter().next();
        let inner_accepts_nil = opt_inner.as_ref().is_some_and(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Nil));
        let in_elem_is_nullable = matches!(in_elem.as_ref(), CalcitTypeAnnotation::Nullable(_));
        let in_elem_is_nil = matches!(in_elem.as_ref(), CalcitTypeAnnotation::Nil);
        let in_elem_vt = wasm_val_type(in_elem.as_ref());
        let in_elem_heap = classify_ownership(in_elem.as_ref()).is_heap_managed() && in_elem_vt == ValType::I32;
        cg.emit_expr(input_arg)?;
        let src_tmp = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalSet(src_tmp));
        let len_tmp = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalGet(src_tmp));
        cg.emit(Instruction::I32Load(mem_i32(8)));
        cg.emit(Instruction::LocalSet(len_tmp));
        let dst_tmp = cg.emit_alloc_list_of_len(len_tmp, DESC_LIST_HEAP);
        let i_tmp = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::LocalSet(i_tmp));
        cg.emit(Instruction::Block(BlockType::Empty));
        cg.emit(Instruction::Loop(BlockType::Empty));
        cg.block_depth += 2;
        {
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::LocalGet(len_tmp));
          cg.emit(Instruction::I32GeU);
          cg.emit(Instruction::BrIf(1));
          let e_tmp = cg.alloc_local(in_elem_vt);
          cg.emit(Instruction::LocalGet(src_tmp));
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::I32Const(3));
          cg.emit(Instruction::I32Shl);
          cg.emit(Instruction::I32Add);
          cg.emit_load_slot(16, in_elem_vt);
          cg.emit(Instruction::LocalSet(e_tmp));
          if in_elem_heap {
            cg.emit(Instruction::LocalGet(e_tmp));
            cg.emit(Instruction::Call(FN_RC_DUP));
          }
          let elem_out_ptr = if in_elem_is_nullable {
            // `Nullable<T>` is already represented as `Option<T>`.
            e_tmp
          } else {
            let opt_ptr = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::I32Const(opt_layout.total_bytes));
            cg.emit(Instruction::Call(FN_ALLOC));
            cg.emit(Instruction::LocalTee(opt_ptr));
            cg.emit(Instruction::I32Const(opt_layout.kind_and_size));
            cg.emit(Instruction::I32Store(mem_i32(4)));
            if in_elem_is_nil && !inner_accepts_nil {
              cg.emit(Instruction::LocalGet(opt_ptr));
              cg.emit(Instruction::I32Const(none_idx));
              cg.emit(Instruction::I32Store(mem_i32(8)));
            } else {
              cg.emit(Instruction::LocalGet(opt_ptr));
              cg.emit(Instruction::I32Const(some_idx));
              cg.emit(Instruction::I32Store(mem_i32(8)));
              cg.emit(Instruction::LocalGet(opt_ptr));
              cg.emit(Instruction::LocalGet(e_tmp));
              cg.emit_store_slot(EnumLayout::payload_offset(0), in_elem_vt);
            }
            opt_ptr
          };
          cg.emit(Instruction::LocalGet(dst_tmp));
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::I32Const(3));
          cg.emit(Instruction::I32Shl);
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::LocalGet(elem_out_ptr));
          cg.emit_store_slot(16, ValType::I32);
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::I32Const(1));
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::LocalSet(i_tmp));
          cg.emit(Instruction::Br(0));
        }
        cg.emit(Instruction::End);
        cg.emit(Instruction::End);
        cg.block_depth -= 2;
        if !input_arg.borrowed {
          cg.emit(Instruction::LocalGet(src_tmp));
          cg.emit(Instruction::Call(FN_RC_DROP));
        }
        cg.emit(Instruction::LocalGet(dst_tmp));
        cg.emit(Instruction::LocalSet(val_tmp));
      } else if let Some(out_opt_ty) = wraps_direct_option {
        if matches!(in_eff, CalcitTypeAnnotation::Nullable(_)) {
          cg.emit_expr(input_arg)?;
          cg.emit(Instruction::LocalSet(val_tmp));
          if input_arg.borrowed {
            cg.emit(Instruction::LocalGet(val_tmp));
            cg.emit(Instruction::Call(FN_RC_DUP));
          }
        } else {
          let opt_layout = cg.resolve_enum_layout(None, out_opt_ty.as_ref(), None)?.clone();
          let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(0) as i32;
          let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(1) as i32;
          let opt_inner = extract_applied_type_args(out_opt_ty.as_ref()).into_iter().next();
          let inner_accepts_nil = opt_inner.as_ref().is_some_and(|t| matches!(t.as_ref(), CalcitTypeAnnotation::Nil));
          let in_vt = wasm_val_type(in_eff);
          let raw_tmp = cg.alloc_local(in_vt);
          cg.emit_expr(input_arg)?;
          cg.emit(Instruction::LocalSet(raw_tmp));
          let opt_ptr = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::I32Const(opt_layout.total_bytes));
          cg.emit(Instruction::Call(FN_ALLOC));
          cg.emit(Instruction::LocalTee(opt_ptr));
          cg.emit(Instruction::I32Const(opt_layout.kind_and_size));
          cg.emit(Instruction::I32Store(mem_i32(4)));
          if matches!(in_eff, CalcitTypeAnnotation::Nil) && !inner_accepts_nil {
            cg.emit(Instruction::LocalGet(opt_ptr));
            cg.emit(Instruction::I32Const(none_idx));
            cg.emit(Instruction::I32Store(mem_i32(8)));
          } else {
            if input_arg.borrowed && effective_ownership(input_arg.ownership, in_eff).is_heap_managed() && in_vt == ValType::I32 {
              cg.emit(Instruction::LocalGet(raw_tmp));
              cg.emit(Instruction::Call(FN_RC_DUP));
            }
            cg.emit(Instruction::LocalGet(opt_ptr));
            cg.emit(Instruction::I32Const(some_idx));
            cg.emit(Instruction::I32Store(mem_i32(8)));
            cg.emit(Instruction::LocalGet(opt_ptr));
            cg.emit(Instruction::LocalGet(raw_tmp));
            cg.emit_store_slot(EnumLayout::payload_offset(0), in_vt);
          }
          cg.emit(Instruction::LocalGet(opt_ptr));
          cg.emit(Instruction::LocalSet(val_tmp));
        }
      } else if ok_ty.as_ref().is_some_and(|t| t.resolve_to_union().is_some())
        && in_eff.resolve_to_union().is_none()
        && classify_ownership(in_eff).is_scalar()
      {
        cg.emit_scalar_union_box(input_arg, in_eff)?;
        cg.emit(Instruction::LocalSet(val_tmp));
      } else {
        cg.emit_expr(input_arg)?;
        cg.emit(Instruction::LocalSet(val_tmp));
        if input_arg.borrowed && effective_ownership(input_arg.ownership, in_eff).is_heap_managed() && ok_vt == ValType::I32 {
          cg.emit(Instruction::LocalGet(val_tmp));
          cg.emit(Instruction::Call(FN_RC_DUP));
        }
      }
      if let Some((r_layout, ok_idx, _)) = res_layout_info {
        let ptr = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::I32Const(r_layout.total_bytes));
        cg.emit(Instruction::Call(FN_ALLOC));
        cg.emit(Instruction::LocalTee(ptr));
        cg.emit(Instruction::I32Const(r_layout.kind_and_size));
        cg.emit(Instruction::I32Store(mem_i32(4)));
        cg.emit(Instruction::LocalGet(ptr));
        cg.emit(Instruction::I32Const(ok_idx as i32));
        cg.emit(Instruction::I32Store(mem_i32(8)));
        cg.emit(Instruction::LocalGet(ptr));
        cg.emit(Instruction::LocalGet(val_tmp));
        cg.emit_store_slot(EnumLayout::payload_offset(0), ok_vt);
        cg.emit(Instruction::LocalGet(ptr));
      } else {
        cg.emit(Instruction::LocalGet(val_tmp));
      }
      Ok(())
    }
    Err(msg) => {
      cg.emit_expr(input_arg)?;
      if effective_ownership(input_arg.ownership, in_eff).is_heap_managed()
        && wasm_val_type(in_eff) == ValType::I32
        && !input_arg.borrowed
      {
        cg.emit(Instruction::Call(FN_RC_DROP));
      } else {
        cg.emit(Instruction::Drop);
      }
      if let Some((r_layout, _, err_idx)) = res_layout_info {
        let (addr, len) = cg.registry.lookup_string(msg.as_bytes());
        let msg_tmp = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::I32Const(addr));
        cg.emit(Instruction::I32Const(len));
        cg.emit(Instruction::Call(FN_STR_FROM_RODATA));
        cg.emit(Instruction::LocalSet(msg_tmp));
        let ptr = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::I32Const(r_layout.total_bytes));
        cg.emit(Instruction::Call(FN_ALLOC));
        cg.emit(Instruction::LocalTee(ptr));
        cg.emit(Instruction::I32Const(r_layout.kind_and_size));
        cg.emit(Instruction::I32Store(mem_i32(4)));
        cg.emit(Instruction::LocalGet(ptr));
        cg.emit(Instruction::I32Const(err_idx as i32));
        cg.emit(Instruction::I32Store(mem_i32(8)));
        cg.emit(Instruction::LocalGet(ptr));
        cg.emit(Instruction::LocalGet(msg_tmp));
        cg.emit_store_slot(EnumLayout::payload_offset(0), ValType::I32);
        cg.emit(Instruction::LocalGet(ptr));
      } else {
        cg.emit(Instruction::Unreachable);
      }
      Ok(())
    }
  }
}

pub(crate) fn try_emit_codec_nominal_borrowed_equals(
  cg: &mut PerceusWasmCtx<'_>,
  ty: &CalcitTypeAnnotation,
  a_local: u32,
  b_local: u32,
) -> Result<bool, PerceusCodegenError> {
  if is_nominal_named(ty, "JsonValue") && cg.codecs.uses_json_eq {
    cg.emit_raw(Instruction::LocalGet(a_local));
    cg.emit_raw(Instruction::LocalGet(b_local));
    cg.emit_raw(Instruction::Call(cg.codecs.fn_json_eq));
    return Ok(true);
  }
  if is_nominal_named(ty, "EdnValue") && cg.codecs.uses_edn_eq {
    cg.emit_raw(Instruction::LocalGet(a_local));
    cg.emit_raw(Instruction::LocalGet(b_local));
    cg.emit_raw(Instruction::Call(cg.codecs.fn_edn_eq));
    return Ok(true);
  }
  Ok(false)
}

pub(crate) fn try_emit_codec_method(
  cg: &mut PerceusWasmCtx<'_>,
  _expr_ty: &CalcitTypeAnnotation,
  receiver: &PerceusExpr,
  recv_ty: &CalcitTypeAnnotation,
  method: &str,
  args: &[PerceusExpr],
) -> Result<bool, PerceusCodegenError> {
  match method {
    "to-json" => {
      cg.expect_arity(".to-json", args, 0)?;
      emit_json_stringify_call(cg, receiver, recv_ty, false)?;
      Ok(true)
    }
    "to-json-pretty" => {
      cg.expect_arity(".to-json-pretty", args, 0)?;
      emit_json_stringify_call(cg, receiver, recv_ty, true)?;
      Ok(true)
    }
    "to-edn" => {
      cg.expect_arity(".to-edn", args, 0)?;
      emit_edn_format_call(cg, receiver, recv_ty, None, false)?;
      Ok(true)
    }
    "parse-cirru-list" if matches!(recv_ty, CalcitTypeAnnotation::String) => {
      cg.expect_arity(".parse-cirru-list", args, 0)?;
      cg.emit_expr(receiver)?;
      cg.emit_raw(Instruction::Call(cg.codecs.fn_cirru_parse_list_entry));
      Ok(true)
    }
    "parse-cirru" if matches!(recv_ty, CalcitTypeAnnotation::String) => {
      cg.expect_arity(".parse-cirru", args, 0)?;
      cg.emit_expr(receiver)?;
      cg.emit_raw(Instruction::Call(cg.codecs.fn_cirru_parse_quote_entry));
      Ok(true)
    }
    _ => Ok(false),
  }
}

pub(crate) fn try_emit_codec_proc(
  cg: &mut PerceusWasmCtx<'_>,
  _expr_ty: &CalcitTypeAnnotation,
  proc: CalcitProc,
  args: &[PerceusExpr],
) -> Result<bool, PerceusCodegenError> {
  match proc {
    CalcitProc::JsonStringify | CalcitProc::JsonPretty => {
      let pretty = matches!(proc, CalcitProc::JsonPretty);
      cg.expect_arity(proc.as_ref(), args, 1)?;
      let val_eff = cg.effective_type(&args[0]);
      emit_json_stringify_call(cg, &args[0], val_eff.as_ref(), pretty)?;
      Ok(true)
    }
    CalcitProc::FormatCirruEdn => {
      if args.is_empty() || args.len() > 2 {
        return Err(PerceusCodegenError::new(
          cg.owner,
          format!("`format-cirru-edn` expects 1 or 2 arguments, got {}", args.len()),
        ));
      }
      let val_eff = cg.effective_type(&args[0]);
      emit_edn_format_call(cg, &args[0], val_eff.as_ref(), args.get(1), true)?;
      Ok(true)
    }
    CalcitProc::FormatCirru => {
      if args.is_empty() || args.len() > 2 {
        return Err(PerceusCodegenError::new(
          cg.owner,
          format!("`format-cirru` expects 1 or 2 arguments, got {}", args.len()),
        ));
      }
      cg.emit_expr(&args[0])?;
      if args[0].borrowed {
        let tmp = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalTee(tmp));
        cg.emit(Instruction::Call(FN_RC_DUP));
        cg.emit(Instruction::LocalGet(tmp));
      }
      if let Some(inline_arg) = args.get(1) {
        cg.emit_expr(inline_arg)?;
      } else {
        cg.emit(Instruction::I32Const(0));
      }
      cg.emit_raw(Instruction::Call(cg.codecs.fn_cirru_format_entry));
      Ok(true)
    }
    CalcitProc::FormatCirruOneLiner => {
      cg.expect_arity("format-cirru-one-liner", args, 1)?;
      cg.emit_expr(&args[0])?;
      if args[0].borrowed {
        let tmp = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalTee(tmp));
        cg.emit(Instruction::Call(FN_RC_DUP));
        cg.emit(Instruction::LocalGet(tmp));
      }
      cg.emit_raw(Instruction::Call(cg.codecs.fn_cirru_one_liner_entry));
      Ok(true)
    }
    CalcitProc::FormatToLisp | CalcitProc::PrStr => {
      let is_lisp = matches!(proc, CalcitProc::FormatToLisp);
      cg.expect_arity(proc.as_ref(), args, 1)?;
      let val_eff = cg.effective_type(&args[0]);
      emit_display_or_lisp_format_call(cg, &args[0], val_eff.as_ref(), if is_lisp { 7 } else { 3 })?;
      Ok(true)
    }
    CalcitProc::ParseCirruList => {
      cg.expect_arity("parse-cirru-list", args, 1)?;
      let ok_ty = cirru_node_list_type();
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(cg.codecs.fn_cirru_parse_list_entry));
      emit_unwrap_codec_result_or_trap(cg, &ok_ty, _expr_ty)?;
      Ok(true)
    }
    CalcitProc::NativeTryParseCirruList => {
      cg.expect_arity("&try-parse-cirru-list", args, 2)?;
      let proto_eff = cg.effective_type(&args[0]);
      cg.emit_expr(&args[0])?;
      if effective_ownership(args[0].ownership, proto_eff.as_ref()).is_heap_managed()
        && wasm_val_type(proto_eff.as_ref()) == ValType::I32
      {
        cg.emit(Instruction::Call(FN_RC_DROP));
      } else {
        cg.emit(Instruction::Drop);
      }
      cg.emit_expr(&args[1])?;
      cg.emit_raw(Instruction::Call(cg.codecs.fn_cirru_parse_list_entry));
      Ok(true)
    }
    CalcitProc::ParseCirru => {
      cg.expect_arity("parse-cirru", args, 1)?;
      let ok_ty = Arc::new(CalcitTypeAnnotation::CirruQuote);
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(cg.codecs.fn_cirru_parse_quote_entry));
      emit_unwrap_codec_result_or_trap(cg, &ok_ty, _expr_ty)?;
      Ok(true)
    }
    CalcitProc::NativeTryParseCirru => {
      cg.expect_arity("&try-parse-cirru", args, 2)?;
      let proto_eff = cg.effective_type(&args[0]);
      cg.emit_expr(&args[0])?;
      if effective_ownership(args[0].ownership, proto_eff.as_ref()).is_heap_managed()
        && wasm_val_type(proto_eff.as_ref()) == ValType::I32
      {
        cg.emit(Instruction::Call(FN_RC_DROP));
      } else {
        cg.emit(Instruction::Drop);
      }
      cg.emit_expr(&args[1])?;
      cg.emit_raw(Instruction::Call(cg.codecs.fn_cirru_parse_quote_entry));
      Ok(true)
    }
    CalcitProc::NativeCirruQuoteToList => {
      cg.expect_arity("&cirru-quote:to-list", args, 1)?;
      cg.emit_expr(&args[0])?;
      let q_tmp = cg.alloc_local(ValType::I32);
      let res_tmp = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::LocalTee(q_tmp));
      cg.emit(Instruction::I32Load(mem_i32(8)));
      cg.emit(Instruction::I32Eqz);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.emit(Instruction::Unreachable);
      cg.emit(Instruction::End);
      cg.emit(Instruction::LocalGet(q_tmp));
      cg.emit_raw(Instruction::Call(cg.codecs.fn_cirru_quote_to_val));
      cg.emit(Instruction::LocalSet(res_tmp));
      if !args[0].borrowed {
        cg.emit(Instruction::LocalGet(q_tmp));
        cg.emit(Instruction::Call(FN_RC_DROP));
      }
      cg.emit(Instruction::LocalGet(res_tmp));
      Ok(true)
    }
    _ => Ok(false),
  }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodecCoreIntrinsic {
  JsonStringify { pretty: bool },
  EdnFormat,
  JsonParse,
  EdnParse,
  ParseCirruList { unwrap: bool },
  ParseCirruQuote { unwrap: bool },
  FormatCirru,
  FormatCirruOneLiner,
  FormatToLisp,
  ToLispyString,
  ParseCirruEdnAs { unwrap: bool },
  FormatCirruEdnAs,
  TryParseJsonAs,
  FormatJsonAs,
  DecodeMapAs { unwrap: bool },
  EncodeMapAs,
}

impl CodecCoreIntrinsic {
  fn from_name(name: &str) -> Option<Self> {
    match name {
      "json:stringify" => Some(Self::JsonStringify { pretty: false }),
      "json:pretty" => Some(Self::JsonStringify { pretty: true }),
      "edn:format" => Some(Self::EdnFormat),
      "json:parse" | "&try-parse-json-value" => Some(Self::JsonParse),
      "edn:parse" => Some(Self::EdnParse),
      "try-parse-cirru-list" => Some(Self::ParseCirruList { unwrap: false }),
      "parse-cirru-list" => Some(Self::ParseCirruList { unwrap: true }),
      "try-parse-cirru" => Some(Self::ParseCirruQuote { unwrap: false }),
      "parse-cirru" => Some(Self::ParseCirruQuote { unwrap: true }),
      "format-cirru" => Some(Self::FormatCirru),
      "format-cirru-one-liner" => Some(Self::FormatCirruOneLiner),
      "format-to-lisp" => Some(Self::FormatToLisp),
      "to-lispy-string" => Some(Self::ToLispyString),
      "try-parse-cirru-edn-as" => Some(Self::ParseCirruEdnAs { unwrap: false }),
      "parse-cirru-edn-as" => Some(Self::ParseCirruEdnAs { unwrap: true }),
      "format-cirru-edn-as" => Some(Self::FormatCirruEdnAs),
      "try-parse-json-as" => Some(Self::TryParseJsonAs),
      "format-json-as" => Some(Self::FormatJsonAs),
      "try-decode-map-as" => Some(Self::DecodeMapAs { unwrap: false }),
      "decode-map-as" => Some(Self::DecodeMapAs { unwrap: true }),
      "encode-map-as" => Some(Self::EncodeMapAs),
      _ => None,
    }
  }
}

pub(crate) fn is_codec_core_intrinsic(name: &str) -> bool {
  CodecCoreIntrinsic::from_name(name).is_some()
}

pub(crate) fn try_emit_codec_core_call(
  cg: &mut PerceusWasmCtx<'_>,
  expr_ty: &CalcitTypeAnnotation,
  name: &str,
  args: &[PerceusExpr],
) -> Result<bool, PerceusCodegenError> {
  let Some(intrinsic) = CodecCoreIntrinsic::from_name(name) else {
    return Ok(false);
  };
  match intrinsic {
    CodecCoreIntrinsic::JsonStringify { pretty } => {
      cg.expect_arity(name, args, 1)?;
      let val_eff = cg.effective_type(&args[0]);
      emit_json_stringify_call(cg, &args[0], val_eff.as_ref(), pretty)?;
      Ok(true)
    }
    CodecCoreIntrinsic::EdnFormat => {
      if args.is_empty() || args.len() > 2 {
        return Err(PerceusCodegenError::new(
          cg.owner,
          format!("`{name}` expects 1 or 2 arguments, got {}", args.len()),
        ));
      }
      let val_eff = cg.effective_type(&args[0]);
      emit_edn_format_call(cg, &args[0], val_eff.as_ref(), args.get(1), false)?;
      Ok(true)
    }
    CodecCoreIntrinsic::JsonParse => {
      cg.expect_arity(name, args, 1)?;
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(cg.codecs.fn_json_parse_entry));
      Ok(true)
    }
    CodecCoreIntrinsic::EdnParse => {
      cg.expect_arity(name, args, 1)?;
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(cg.codecs.fn_edn_parse_ev_entry));
      Ok(true)
    }
    CodecCoreIntrinsic::FormatCirru => {
      if args.is_empty() || args.len() > 2 {
        return Err(PerceusCodegenError::new(
          cg.owner,
          format!("`format-cirru` expects 1 or 2 arguments, got {}", args.len()),
        ));
      }
      cg.emit_expr(&args[0])?;
      if args[0].borrowed {
        let tmp = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalTee(tmp));
        cg.emit(Instruction::Call(FN_RC_DUP));
        cg.emit(Instruction::LocalGet(tmp));
      }
      if let Some(inline_arg) = args.get(1) {
        cg.emit_expr(inline_arg)?;
      } else {
        cg.emit(Instruction::I32Const(0));
      }
      cg.emit_raw(Instruction::Call(cg.codecs.fn_cirru_format_entry));
      Ok(true)
    }
    CodecCoreIntrinsic::FormatCirruOneLiner => {
      cg.expect_arity("format-cirru-one-liner", args, 1)?;
      cg.emit_expr(&args[0])?;
      if args[0].borrowed {
        let tmp = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalTee(tmp));
        cg.emit(Instruction::Call(FN_RC_DUP));
        cg.emit(Instruction::LocalGet(tmp));
      }
      cg.emit_raw(Instruction::Call(cg.codecs.fn_cirru_one_liner_entry));
      Ok(true)
    }
    CodecCoreIntrinsic::FormatToLisp => {
      cg.expect_arity("format-to-lisp", args, 1)?;
      let val_eff = cg.effective_type(&args[0]);
      emit_display_or_lisp_format_call(cg, &args[0], val_eff.as_ref(), 7)?;
      Ok(true)
    }
    CodecCoreIntrinsic::ToLispyString => {
      cg.expect_arity("to-lispy-string", args, 1)?;
      let val_eff = cg.effective_type(&args[0]);
      emit_display_or_lisp_format_call(cg, &args[0], val_eff.as_ref(), 3)?;
      Ok(true)
    }
    CodecCoreIntrinsic::ParseCirruList { unwrap } => {
      cg.expect_arity(name, args, 1)?;
      let ok_ty = cirru_node_list_type();
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(cg.codecs.fn_cirru_parse_list_entry));
      if unwrap {
        emit_unwrap_codec_result_or_trap(cg, &ok_ty, expr_ty)?;
      }
      Ok(true)
    }
    CodecCoreIntrinsic::ParseCirruQuote { unwrap } => {
      cg.expect_arity(name, args, 1)?;
      let ok_ty = Arc::new(CalcitTypeAnnotation::CirruQuote);
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(cg.codecs.fn_cirru_parse_quote_entry));
      if unwrap {
        emit_unwrap_codec_result_or_trap(cg, &ok_ty, expr_ty)?;
      }
      Ok(true)
    }
    CodecCoreIntrinsic::ParseCirruEdnAs { unwrap } => {
      cg.expect_arity(name, args, 2)?;
      let PerceusExprKind::Literal(TypedLiteral::Str(shape_json)) = &args[1].kind else {
        return Err(PerceusCodegenError::new(
          cg.owner,
          format!("`{name}` requires a static DataShape descriptor literal"),
        ));
      };
      let spec = cg
        .codecs
        .edn_decoders
        .get(shape_json.as_ref())
        .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("missing pre-registered EDN decoder for `{name}`")))?;
      let entry_idx = spec.entry_try_fn_idx;
      let root_ty = spec.node_types[spec.graph.root].clone();
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(entry_idx));
      if unwrap {
        emit_unwrap_codec_result_or_trap(cg, &root_ty, expr_ty)?;
      }
      Ok(true)
    }
    CodecCoreIntrinsic::TryParseJsonAs => {
      cg.expect_arity(name, args, 2)?;
      let PerceusExprKind::Literal(TypedLiteral::Str(shape_json)) = &args[1].kind else {
        return Err(PerceusCodegenError::new(
          cg.owner,
          "`try-parse-json-as` requires a static DataShape descriptor literal",
        ));
      };
      let key = format!("jv_strict::{shape_json}");
      let spec = cg
        .codecs
        .map_decoders
        .get(&key)
        .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("missing pre-registered JSON decoder for `{name}`")))?;
      let dec_entry_idx = spec.entry_try_fn_idx;
      let root_ty = spec.node_types[spec.graph.root].clone();

      let jv_ty = Arc::new(CalcitTypeAnnotation::TypeRef(
        Arc::from("calcit.core/JsonValue"),
        Arc::new(Vec::new()),
      ));
      let jv_res_ty = result_str_err_type(jv_ty);
      let jv_res_layout = cg.resolve_enum_layout(None, jv_res_ty.as_ref(), None)?;
      let jv_ok_idx = jv_res_layout
        .resolve_variant_index(&EdnTag::new("ok"), None)
        .ok_or_else(|| PerceusCodegenError::new(cg.owner, "Result<JsonValue, String> missing `:ok`"))? as i32;

      let out_res_ty = result_str_err_type(root_ty);
      let out_res_layout = cg.resolve_enum_layout(None, out_res_ty.as_ref(), None)?;
      let out_err_idx = out_res_layout
        .resolve_variant_index(&EdnTag::new("err"), None)
        .ok_or_else(|| PerceusCodegenError::new(cg.owner, "Result<T, String> missing `:err`"))? as i32;

      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(cg.codecs.fn_json_parse_entry));
      let parse_res = cg.alloc_local(ValType::I32);
      let payload = cg.alloc_local(ValType::I32);
      let out_res = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::LocalTee(parse_res));
      cg.emit(Instruction::I32Load(mem_i32(8)));
      cg.emit(Instruction::I32Const(jv_ok_idx));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
      cg.block_depth += 1;
      {
        cg.emit(Instruction::LocalGet(parse_res));
        cg.emit(Instruction::I32Load(mem_i32(EnumLayout::payload_offset(0))));
        cg.emit(Instruction::LocalTee(payload));
        cg.emit(Instruction::Call(FN_RC_DUP));
        cg.emit(Instruction::LocalGet(parse_res));
        cg.emit(Instruction::Call(FN_RC_DROP));
        cg.emit(Instruction::LocalGet(payload));
        cg.emit_raw(Instruction::Call(dec_entry_idx));
      }
      cg.emit(Instruction::Else);
      {
        cg.emit(Instruction::LocalGet(parse_res));
        cg.emit(Instruction::I32Load(mem_i32(EnumLayout::payload_offset(0))));
        cg.emit(Instruction::LocalTee(payload));
        cg.emit(Instruction::Call(FN_RC_DUP));
        cg.emit(Instruction::LocalGet(parse_res));
        cg.emit(Instruction::Call(FN_RC_DROP));
        cg.emit(Instruction::I32Const(out_res_layout.total_bytes));
        cg.emit(Instruction::Call(FN_ALLOC));
        cg.emit(Instruction::LocalTee(out_res));
        cg.emit(Instruction::I32Const(out_res_layout.kind_and_size));
        cg.emit(Instruction::I32Store(mem_i32(4)));
        cg.emit(Instruction::LocalGet(out_res));
        cg.emit(Instruction::I32Const(out_err_idx));
        cg.emit(Instruction::I32Store(mem_i32(8)));
        cg.emit(Instruction::LocalGet(out_res));
        cg.emit(Instruction::LocalGet(payload));
        cg.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));
        cg.emit(Instruction::LocalGet(out_res));
      }
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
      Ok(true)
    }
    CodecCoreIntrinsic::FormatCirruEdnAs => {
      cg.expect_arity(name, args, 2)?;
      let val_eff = cg.effective_type(&args[0]);
      emit_edn_as_format_call(cg, &args[0], val_eff.as_ref())?;
      Ok(true)
    }
    CodecCoreIntrinsic::FormatJsonAs => {
      cg.expect_arity(name, args, 2)?;
      let val_eff = cg.effective_type(&args[0]);
      emit_json_stringify_call(cg, &args[0], val_eff.as_ref(), false)?;
      Ok(true)
    }
    CodecCoreIntrinsic::DecodeMapAs { unwrap } => {
      cg.expect_arity(name, args, 2)?;
      let PerceusExprKind::Literal(TypedLiteral::Str(shape_json)) = &args[1].kind else {
        if unwrap {
          return Ok(false);
        }
        return Err(PerceusCodegenError::new(
          cg.owner,
          format!("`{name}` requires a static DataShape descriptor literal"),
        ));
      };
      let in_eff = cg.effective_type(&args[0]);
      if unwrap && matches!(in_eff.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic) {
        return Ok(false);
      }
      let Ok((in_tag, _)) = classify_map_decode_input(cg.owner, in_eff.as_ref()) else {
        emit_static_try_decode_map_as(cg, expr_ty, &args[0], in_eff.as_ref(), shape_json.as_ref(), unwrap)?;
        return Ok(true);
      };
      let key = format!("{in_tag}::{shape_json}");
      let spec = cg
        .codecs
        .map_decoders
        .get(&key)
        .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("missing pre-registered map decoder for `{name}`")))?;
      let entry_idx = spec.entry_try_fn_idx;
      let root_ty = spec.node_types[spec.graph.root].clone();
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(entry_idx));
      if unwrap {
        emit_unwrap_codec_result_or_trap(cg, &root_ty, expr_ty)?;
      }
      Ok(true)
    }
    CodecCoreIntrinsic::EncodeMapAs => {
      cg.expect_arity(name, args, 2)?;
      let PerceusExprKind::Literal(TypedLiteral::Str(shape_json)) = &args[1].kind else {
        return Err(PerceusCodegenError::new(
          cg.owner,
          "`encode-map-as` requires a static DataShape descriptor literal",
        ));
      };
      let key = map_encoder_spec_key(cg.owner, expr_ty, shape_json.as_ref(), cg.registry)?;
      let entry_idx = cg
        .codecs
        .map_encoders
        .get(&key)
        .map(|s| s.entry_fn_idx)
        .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("missing pre-registered map encoder `{key}`")))?;
      cg.emit_expr(&args[0])?;
      cg.emit_raw(Instruction::Call(entry_idx));
      Ok(true)
    }
  }
}

fn emit_unwrap_codec_result_or_trap(
  cg: &mut PerceusWasmCtx<'_>,
  ok_ty: &Arc<CalcitTypeAnnotation>,
  expr_ty: &CalcitTypeAnnotation,
) -> Result<(), PerceusCodegenError> {
  let res_ty = result_str_err_type(ok_ty.clone());
  let r_layout = cg.resolve_enum_layout(None, res_ty.as_ref(), None)?;
  let ok_idx = r_layout
    .resolve_variant_index(&EdnTag::new("ok"), None)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, "Result layout missing `:ok`"))?;
  let v_ty = wasm_val_type(expr_ty);
  let is_heap = classify_ownership(expr_ty).is_heap_managed() && v_ty == ValType::I32;

  let r_tmp = cg.alloc_local(ValType::I32);
  cg.emit(Instruction::LocalTee(r_tmp));
  cg.emit(Instruction::I32Load(mem_i32(8)));
  cg.emit(Instruction::I32Const(ok_idx as i32));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::If(BlockType::Result(v_ty)));
  cg.block_depth += 1;
  {
    let v_tmp = cg.alloc_local(v_ty);
    cg.emit(Instruction::LocalGet(r_tmp));
    cg.emit_load_slot(EnumLayout::payload_offset(0), v_ty);
    cg.emit(Instruction::LocalSet(v_tmp));
    if is_heap {
      cg.emit(Instruction::LocalGet(v_tmp));
      cg.emit(Instruction::Call(FN_RC_DUP));
    }
    cg.emit(Instruction::LocalGet(r_tmp));
    cg.emit(Instruction::Call(FN_RC_DROP));
    cg.emit(Instruction::LocalGet(v_tmp));
  }
  cg.emit(Instruction::Else);
  {
    cg.emit(Instruction::LocalGet(r_tmp));
    cg.emit(Instruction::Call(FN_RC_DROP));
    cg.emit(Instruction::Unreachable);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;
  Ok(())
}

fn emit_json_stringify_call(
  cg: &mut PerceusWasmCtx<'_>,
  val_expr: &PerceusExpr,
  val_ty: &CalcitTypeAnnotation,
  pretty: bool,
) -> Result<(), PerceusCodegenError> {
  let norm = unwrap_schema_alias(val_ty).unwrap_or_else(|| Arc::new(val_ty.clone()));
  let full_key = json_serializer_key(cg.registry, norm.as_ref(), pretty)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("cannot serialize `{norm:?}` to JSON")))?;
  let spec = cg
    .codecs
    .json_serializers
    .get(&full_key)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("missing JSON serializer for `{full_key}`")))?;
  let fn_idx = spec.fn_idx;
  let vt = wasm_val_type(norm.as_ref());
  let is_heap = effective_ownership(val_expr.ownership, norm.as_ref()).is_heap_managed() && vt == ValType::I32;

  cg.emit_expr(val_expr)?;
  let val_tmp = cg.alloc_local(vt);
  cg.emit(Instruction::LocalSet(val_tmp));

  let sb = cg.alloc_local(ValType::I32);
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_new));
  cg.emit(Instruction::LocalTee(sb));
  cg.emit(Instruction::LocalGet(val_tmp));
  cg.emit(Instruction::I32Const(0));
  cg.emit_raw(Instruction::Call(fn_idx));

  if is_heap {
    cg.emit(Instruction::LocalGet(val_tmp));
    cg.emit(Instruction::Call(FN_RC_DROP));
  }

  cg.emit(Instruction::LocalGet(sb));
  cg.emit(Instruction::I32Load(mem_i32(SB_FAILED_OFFSET)));
  cg.emit(Instruction::If(BlockType::Empty));
  cg.emit(Instruction::LocalGet(sb));
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_free));
  cg.emit(Instruction::Unreachable);
  cg.emit(Instruction::End);
  cg.emit(Instruction::LocalGet(sb));
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_finish));
  Ok(())
}

fn is_edn_top_level_scalar(ty: &CalcitTypeAnnotation) -> bool {
  if let Some(exp) = unwrap_schema_alias(ty) {
    return is_edn_top_level_scalar(exp.as_ref());
  }
  matches!(
    ty,
    CalcitTypeAnnotation::Nil
      | CalcitTypeAnnotation::Unit
      | CalcitTypeAnnotation::Bool
      | CalcitTypeAnnotation::Number
      | CalcitTypeAnnotation::Numeric(_)
      | CalcitTypeAnnotation::String
      | CalcitTypeAnnotation::Symbol
      | CalcitTypeAnnotation::Tag
  )
}

fn emit_edn_as_format_call(
  cg: &mut PerceusWasmCtx<'_>,
  val_expr: &PerceusExpr,
  val_ty: &CalcitTypeAnnotation,
) -> Result<(), PerceusCodegenError> {
  let norm = unwrap_schema_alias(val_ty).unwrap_or_else(|| Arc::new(val_ty.clone()));
  let base_key = cg
    .registry
    .monomorphized_type_key(norm.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("cannot format `{norm:?}` to Cirru EDN")))?;
  let full_key = format!("edn_as:{base_key}");
  let spec = cg
    .codecs
    .edn_formatters
    .get(&full_key)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("missing Cirru EDN formatter for `{full_key}`")))?;
  let fn_idx = spec.fn_idx;
  let vt = wasm_val_type(norm.as_ref());
  let is_heap = effective_ownership(val_expr.ownership, norm.as_ref()).is_heap_managed() && vt == ValType::I32;

  cg.emit_expr(val_expr)?;
  let val_tmp = cg.alloc_local(vt);
  cg.emit(Instruction::LocalSet(val_tmp));

  let sb = cg.alloc_local(ValType::I32);
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_new));
  cg.emit(Instruction::LocalTee(sb));
  cg.emit(Instruction::LocalGet(val_tmp));
  cg.emit(Instruction::I32Const(0));
  cg.emit_raw(Instruction::Call(fn_idx));

  if is_heap {
    cg.emit(Instruction::LocalGet(val_tmp));
    cg.emit(Instruction::Call(FN_RC_DROP));
  }

  cg.emit(Instruction::LocalGet(sb));
  cg.emit(Instruction::I32Load(mem_i32(12)));
  cg.emit(Instruction::I32Const(64 * 1024));
  cg.emit(Instruction::I32GtU);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.emit(Instruction::Unreachable);
  cg.emit(Instruction::End);

  cg.emit(Instruction::LocalGet(sb));
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_finish));
  Ok(())
}

fn emit_edn_format_call(
  cg: &mut PerceusWasmCtx<'_>,
  val_expr: &PerceusExpr,
  val_ty: &CalcitTypeAnnotation,
  flag_expr: Option<&PerceusExpr>,
  wrap_newlines: bool,
) -> Result<(), PerceusCodegenError> {
  let norm = unwrap_schema_alias(val_ty).unwrap_or_else(|| Arc::new(val_ty.clone()));
  let base_key = cg
    .registry
    .monomorphized_type_key(norm.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("cannot format `{norm:?}` to Cirru EDN")))?;
  let full_key = format!("edn:{base_key}");
  let spec = cg
    .codecs
    .edn_formatters
    .get(&full_key)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("missing Cirru EDN formatter for `{full_key}`")))?;
  let fn_idx = spec.fn_idx;
  let vt = wasm_val_type(norm.as_ref());
  let is_heap = effective_ownership(val_expr.ownership, norm.as_ref()).is_heap_managed() && vt == ValType::I32;

  cg.emit_expr(val_expr)?;
  let val_tmp = cg.alloc_local(vt);
  cg.emit(Instruction::LocalSet(val_tmp));

  if let Some(flag) = flag_expr {
    cg.emit_expr(flag)?;
    if flag.ownership.is_heap_managed() {
      cg.emit(Instruction::Call(FN_RC_DROP));
    } else {
      cg.emit(Instruction::Drop);
    }
  }

  let sb = cg.alloc_local(ValType::I32);
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_new));
  cg.emit(Instruction::LocalSet(sb));

  if wrap_newlines {
    // Leading '\n'
    cg.emit(Instruction::LocalGet(sb));
    cg.emit(Instruction::I32Const(b'\n' as i32));
    cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_push_u8));
  }

  if is_edn_top_level_scalar(norm.as_ref()) {
    let (do_addr, do_len) = cg.registry.lookup_string(b"do ");
    cg.emit(Instruction::LocalGet(sb));
    cg.emit(Instruction::I32Const(do_addr));
    cg.emit(Instruction::I32Const(do_len));
    cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_push_bytes));
  } else if is_nominal_named(norm.as_ref(), "EdnValue") {
    // Dynamic EdnValue: emit `do ` if variant is scalar (:nil, :bool, :number, :string, :symbol, :tag)
    let ev_layout = cg.resolve_enum_layout(None, norm.as_ref(), None)?;
    let list_idx = ev_layout.resolve_variant_index(&EdnTag::new("list"), None).unwrap_or(99) as i32;
    let map_idx = ev_layout.resolve_variant_index(&EdnTag::new("map"), None).unwrap_or(99) as i32;
    let set_idx = ev_layout.resolve_variant_index(&EdnTag::new("set"), None).unwrap_or(99) as i32;
    let tag_tmp = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(val_tmp));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(tag_tmp));
    cg.emit(Instruction::I32Const(list_idx));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::LocalGet(tag_tmp));
    cg.emit(Instruction::I32Const(map_idx));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::I32And);
    cg.emit(Instruction::LocalGet(tag_tmp));
    cg.emit(Instruction::I32Const(set_idx));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::I32And);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    let (do_addr, do_len) = cg.registry.lookup_string(b"do ");
    cg.emit(Instruction::LocalGet(sb));
    cg.emit(Instruction::I32Const(do_addr));
    cg.emit(Instruction::I32Const(do_len));
    cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_push_bytes));
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  cg.emit(Instruction::LocalGet(sb));
  cg.emit(Instruction::LocalGet(val_tmp));
  cg.emit(Instruction::I32Const(0));
  cg.emit_raw(Instruction::Call(fn_idx));

  if wrap_newlines {
    // Trailing '\n'
    cg.emit(Instruction::LocalGet(sb));
    cg.emit(Instruction::I32Const(b'\n' as i32));
    cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_push_u8));
  }

  if is_heap {
    cg.emit(Instruction::LocalGet(val_tmp));
    cg.emit(Instruction::Call(FN_RC_DROP));
  }

  // Enforce MAX_EDN_OUTPUT_BYTES (64 KiB) matching legacy WASM Cirru EDN formatter limit.
  cg.emit(Instruction::LocalGet(sb));
  cg.emit(Instruction::I32Load(mem_i32(12)));
  cg.emit(Instruction::I32Const(64 * 1024));
  cg.emit(Instruction::I32GtU);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.emit(Instruction::Unreachable);
  cg.emit(Instruction::End);

  cg.emit(Instruction::LocalGet(sb));
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_finish));
  Ok(())
}

pub(super) fn is_numeric_str_format_target(ty: &CalcitTypeAnnotation) -> bool {
  if let Some(expanded) = unwrap_schema_alias(ty) {
    return is_numeric_str_format_target(expanded.as_ref());
  }
  match ty {
    CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => true,
    CalcitTypeAnnotation::Nullable(inner) => is_numeric_str_format_target(inner.as_ref()),
    _ => false,
  }
}

pub(super) fn is_compound_str_format_target(ty: &CalcitTypeAnnotation) -> bool {
  if let Some(expanded) = unwrap_schema_alias(ty) {
    return is_compound_str_format_target(expanded.as_ref());
  }
  matches!(
    ty,
    CalcitTypeAnnotation::List(_)
      | CalcitTypeAnnotation::Set(_)
      | CalcitTypeAnnotation::Map(_, _)
      | CalcitTypeAnnotation::Tuple(_)
      | CalcitTypeAnnotation::Struct(_, _)
      | CalcitTypeAnnotation::Enum(_, _)
      | CalcitTypeAnnotation::Union(_)
      | CalcitTypeAnnotation::TypeRef(_, _)
      | CalcitTypeAnnotation::Nullable(_)
      | CalcitTypeAnnotation::Any
  )
}

fn emit_display_or_lisp_format_call(
  cg: &mut PerceusWasmCtx<'_>,
  val_expr: &PerceusExpr,
  val_ty: &CalcitTypeAnnotation,
  mode_flags: i32,
) -> Result<(), PerceusCodegenError> {
  let norm = unwrap_schema_alias(val_ty).unwrap_or_else(|| Arc::new(val_ty.clone()));
  let base_key = cg
    .registry
    .monomorphized_type_key(norm.as_ref(), 0)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("cannot format `{norm:?}`")))?;
  let full_key = format!("edn:{base_key}");
  let spec = cg
    .codecs
    .edn_formatters
    .get(&full_key)
    .ok_or_else(|| PerceusCodegenError::new(cg.owner, format!("missing formatter for `{full_key}`")))?;
  let fn_idx = spec.fn_idx;
  let vt = wasm_val_type(norm.as_ref());
  let is_heap = effective_ownership(val_expr.ownership, norm.as_ref()).is_heap_managed() && vt == ValType::I32;

  cg.emit_expr(val_expr)?;
  let val_tmp = cg.alloc_local(vt);
  cg.emit(Instruction::LocalSet(val_tmp));

  let sb = cg.alloc_local(ValType::I32);
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_new));
  cg.emit(Instruction::LocalTee(sb));
  cg.emit(Instruction::LocalGet(val_tmp));
  cg.emit(Instruction::I32Const(mode_flags));
  cg.emit_raw(Instruction::Call(fn_idx));

  if is_heap && !val_expr.borrowed {
    cg.emit(Instruction::LocalGet(val_tmp));
    cg.emit(Instruction::Call(FN_RC_DROP));
  }

  cg.emit(Instruction::LocalGet(sb));
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_finish));
  Ok(())
}

pub(crate) fn try_emit_local_compound_to_str(
  cg: &mut PerceusWasmCtx<'_>,
  val_local: u32,
  val_ty: &CalcitTypeAnnotation,
) -> Result<Option<u32>, PerceusCodegenError> {
  if !is_compound_str_format_target(val_ty) {
    return Ok(None);
  }
  let norm = unwrap_schema_alias(val_ty).unwrap_or_else(|| Arc::new(val_ty.clone()));
  let Some(base_key) = cg.registry.monomorphized_type_key(norm.as_ref(), 0) else {
    return Ok(None);
  };
  let full_key = format!("edn:{base_key}");
  let Some(spec) = cg.codecs.edn_formatters.get(&full_key) else {
    return Ok(None);
  };
  let fn_idx = spec.fn_idx;
  let vt = wasm_val_type(norm.as_ref());
  let is_heap = classify_ownership(norm.as_ref()).is_heap_managed() && vt == ValType::I32;

  let sb = cg.alloc_local(ValType::I32);
  let out = cg.alloc_local(ValType::I32);
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_new));
  cg.emit(Instruction::LocalTee(sb));
  cg.emit(Instruction::LocalGet(val_local));
  cg.emit(Instruction::I32Const(3));
  cg.emit_raw(Instruction::Call(fn_idx));

  if is_heap {
    cg.emit(Instruction::LocalGet(val_local));
    cg.emit(Instruction::Call(FN_RC_DROP));
  }

  cg.emit(Instruction::LocalGet(sb));
  cg.emit_raw(Instruction::Call(cg.codecs.fn_sb_finish));
  cg.emit(Instruction::LocalSet(out));
  Ok(Some(out))
}
