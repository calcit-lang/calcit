//! Nominal Struct and Enum arms of monomorphized Cirru EDN decoding.

use cirru_edn::EdnTag;
use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  EnumLayout, FN_ALLOC, FN_RC_DROP, PerceusCodegenError, classify_ownership, mem_f64, mem_i32, wasm_val_type,
};

use super::super::cirru_parse::emit_cirru_load_leaf_ptr_len;
use super::super::data_shape::{ShapeNode, emit_materialize_shape_default};
use super::super::emit_bytes_eq_const;
use super::EdnDecodeNodeCtx;

pub(super) fn emit_decode_nominal(f: &mut Function, ctx: &EdnDecodeNodeCtx<'_>, node: &ShapeNode) -> Result<(), PerceusCodegenError> {
  let EdnDecodeNodeCtx {
    spec, node_ty, env, io, ..
  } = *ctx;
  let seen_local = |k: usize| ctx.seen_local(k);
  let val_i32_local = |k: usize| ctx.val_i32_local(k);
  let val_f64_local = |k: usize| ctx.val_f64_local(k);

  match node {
    ShapeNode::Struct {
      id,
      name,
      fields,
      defaults,
    } => {
      let s_layout = env
        .registry
        .lookup_struct_spec(None, node_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$edn_dec", format!("missing struct layout for `{name}`")))?;

      let emit_cleanup_seen_fields = |f: &mut Function| {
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
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Head leaf may be clean `{}` (pairs start at child 1) or legacy `%{}` (child 1 is `'Name` / `:Name`, pairs start at child 2).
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
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::LocalSet(9));
      }
      f.instruction(&Instruction::Else);
      {
        emit_bytes_eq_const(f, 5, 6, b"%{}");
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(8));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32LtU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // Validate struct name tag at child 1 (`'Name`, `:Name`, `'ns/Name`, `:ns/Name`)
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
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

        let mut allowed_names = vec![format!("'{name}"), format!(":{name}")];
        if !id.is_empty() && id != name {
          allowed_names.push(format!("'{id}"));
          allowed_names.push(format!(":{id}"));
        }
        f.instruction(&Instruction::I32Const(0));
        for an in &allowed_names {
          emit_bytes_eq_const(f, 5, 6, an.as_bytes());
          f.instruction(&Instruction::I32Or);
        }
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::LocalSet(9));
      }
      f.instruction(&Instruction::End);

      for fi in 0..fields.len() {
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(seen_local(fi)));
      }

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

        // Each entry must be a 2-element list `(:field val)`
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
        emit_cleanup_seen_fields(f);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // Load field key leaf (`children[pair.start]`)
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::LocalGet(14));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::LocalSet(12));
        emit_cirru_load_leaf_ptr_len(f, 0, 12, 13, 4, 5, 6);
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_cleanup_seen_fields(f);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        // Load field value AST idx (`children[pair.start + 1]`)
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
        f.instruction(&Instruction::LocalSet(13));

        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::LocalSet(15));
        for (fi, (fname, fnode)) in fields.iter().enumerate() {
          let k_colon = format!(":{fname}");
          let k_pipe = format!("|{fname}");
          emit_bytes_eq_const(f, 5, 6, k_colon.as_bytes());
          emit_bytes_eq_const(f, 5, 6, k_pipe.as_bytes());
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            // Reject duplicate field keys in both `{}` and `%{}` struct forms.
            f.instruction(&Instruction::LocalGet(seen_local(fi)));
            f.instruction(&Instruction::If(BlockType::Empty));
            emit_cleanup_seen_fields(f);
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            let fty = &spec.node_types[*fnode];
            let fvt = wasm_val_type(fty.as_ref());

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::Call(spec.node_fn_indices[*fnode]));
            f.instruction(&Instruction::I32Eqz);
            f.instruction(&Instruction::If(BlockType::Empty));
            emit_cleanup_seen_fields(f);
            f.instruction(&Instruction::I32Const(0));
            f.instruction(&Instruction::Return);
            f.instruction(&Instruction::End);

            match fvt {
              ValType::F64 => {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::F64Load(mem_f64(8)));
                f.instruction(&Instruction::LocalSet(val_f64_local(fi)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(val_i32_local(fi)));
              }
            }
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::LocalSet(seen_local(fi)));
            f.instruction(&Instruction::I32Const(1));
            f.instruction(&Instruction::LocalSet(15));
          }
          f.instruction(&Instruction::End);
        }

        // Closed struct validation: reject unknown fields!
        f.instruction(&Instruction::LocalGet(15));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        emit_cleanup_seen_fields(f);
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(9));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(9));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);

      // Verify all required fields are present (or default `MapOption` / `Option` fields to `None`)
      for (fi, (_, fnode)) in fields.iter().enumerate() {
        let fty = &spec.node_types[*fnode];
        f.instruction(&Instruction::LocalGet(seen_local(fi)));
        f.instruction(&Instruction::I32Eqz);
        f.instruction(&Instruction::If(BlockType::Empty));
        if matches!(spec.graph.nodes[*fnode], ShapeNode::MapOption { .. }) || fty.is_option_type() {
          let opt_layout = env
            .registry
            .lookup_enum_spec(None, fty.as_ref(), None)
            .ok_or_else(|| PerceusCodegenError::new("$edn_dec", "missing Option field layout"))?;
          let none_idx = opt_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;
          f.instruction(&Instruction::I32Const(opt_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(12));
          f.instruction(&Instruction::I32Const(opt_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(none_idx));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(12));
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
            12,
            val_i32_local(fi),
            val_f64_local(fi),
          )?;
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::LocalSet(seen_local(fi)));
        } else {
          emit_cleanup_seen_fields(f);
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);
      }

      // Allocate Perceus struct and store all fields
      f.instruction(&Instruction::I32Const(s_layout.total_bytes));
      f.instruction(&Instruction::Call(io + FN_ALLOC));
      f.instruction(&Instruction::LocalTee(11));
      f.instruction(&Instruction::I32Const(s_layout.kind_and_size));
      f.instruction(&Instruction::I32Store(mem_i32(4)));

      for (fi, (fname, fnode)) in fields.iter().enumerate() {
        let layout_idx = s_layout
          .resolve_field_index(&EdnTag::new(fname.as_str()), None)
          .ok_or_else(|| PerceusCodegenError::new("$edn_dec", format!("unknown struct field `{fname}`")))?;
        let offset = s_layout.field_offset(layout_idx);
        f.instruction(&Instruction::LocalGet(11));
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

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(11));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
      f.instruction(&Instruction::I32Const(1));
    }
    ShapeNode::Enum { id, name, variants } => {
      let e_layout = env
        .registry
        .lookup_enum_spec(None, node_ty.as_ref(), None)
        .ok_or_else(|| PerceusCodegenError::new("$edn_dec", format!("missing enum layout for `{name}`")))?;

      // Leaf form: accept `nil` for `Option`, or `:variant` tag for 0-payload enum variants.
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        if node_ty.is_option_type()
          && let Some(none_idx) = e_layout.resolve_variant_index(&EdnTag::new("none"), None)
        {
          emit_bytes_eq_const(f, 5, 6, b"nil");
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(e_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(11));
          f.instruction(&Instruction::I32Const(e_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(none_idx as i32));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);
        }
        for (vname, payloads) in variants {
          if !payloads.is_empty() {
            continue;
          }
          let v_idx = e_layout
            .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
            .ok_or_else(|| PerceusCodegenError::new("$edn_dec", format!("unknown enum variant `{vname}`")))?;
          let c_var = format!(":{vname}");
          emit_bytes_eq_const(f, 5, 6, c_var.as_bytes());
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(e_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(11));
          f.instruction(&Instruction::I32Const(e_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(v_idx as i32));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::Return);
      }
      f.instruction(&Instruction::End);

      // List forms:
      // - `(:: :variant/'variant p0 ...)` -> payload_start (local 12) = 2, allow `'variant` (local 15 = 1)
      // - `([] :variant p0 ...)`          -> payload_start (local 12) = 2, require `:variant` (local 15 = 0)
      // - `(%:: 'Enum/:Enum 'variant/:variant p0 ...)` -> payload_start (local 12) = 3, allow `'variant` (local 15 = 1)
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::LocalTee(8));
      f.instruction(&Instruction::I32Const(2));
      f.instruction(&Instruction::I32LtU);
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

      emit_bytes_eq_const(f, 5, 6, b"::");
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::LocalSet(12));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::LocalSet(15));
      }
      f.instruction(&Instruction::Else);
      {
        emit_bytes_eq_const(f, 5, 6, b"[]");
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::I32Const(2));
          f.instruction(&Instruction::LocalSet(12));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::LocalSet(15));
        }
        f.instruction(&Instruction::Else);
        {
          emit_bytes_eq_const(f, 5, 6, b"%::");
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32LtU);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          // Child 1 == `'EnumName` or `:EnumName`
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(20)));
          f.instruction(&Instruction::LocalGet(7));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Add);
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

          let mut allowed_names = vec![format!("'{name}"), format!(":{name}")];
          if !id.is_empty() && id != name {
            allowed_names.push(format!("'{id}"));
            allowed_names.push(format!(":{id}"));
          }
          f.instruction(&Instruction::I32Const(0));
          for an in &allowed_names {
            emit_bytes_eq_const(f, 5, 6, an.as_bytes());
            f.instruction(&Instruction::I32Or);
          }
          f.instruction(&Instruction::I32Eqz);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::LocalSet(12));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::LocalSet(15));
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);

      // Variant leaf is at child `payload_start - 1` (`local 12 - 1`)
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(20)));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(12));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::I32Add);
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

      for (vname, payloads) in variants {
        let v_idx = e_layout
          .resolve_variant_index(&EdnTag::new(vname.as_str()), None)
          .ok_or_else(|| PerceusCodegenError::new("$edn_dec", format!("unknown enum variant `{vname}`")))?;
        let q_var = format!("'{vname}");
        let c_var = format!(":{vname}");
        emit_bytes_eq_const(f, 5, 6, c_var.as_bytes());
        f.instruction(&Instruction::LocalGet(15));
        emit_bytes_eq_const(f, 5, 6, q_var.as_bytes());
        f.instruction(&Instruction::I32And);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(8));
          f.instruction(&Instruction::LocalGet(12));
          f.instruction(&Instruction::I32Const(payloads.len() as i32));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Ne);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::I32Const(0));
          f.instruction(&Instruction::Return);
          f.instruction(&Instruction::End);

          for (pi, &pnode) in payloads.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::I32Load(mem_i32(20)));
            f.instruction(&Instruction::LocalGet(7));
            f.instruction(&Instruction::LocalGet(12));
            f.instruction(&Instruction::I32Const(pi as i32));
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Const(2));
            f.instruction(&Instruction::I32Shl);
            f.instruction(&Instruction::I32Add);
            f.instruction(&Instruction::I32Load(mem_i32(8)));
            f.instruction(&Instruction::LocalSet(13));

            f.instruction(&Instruction::LocalGet(0));
            f.instruction(&Instruction::LocalGet(13));
            f.instruction(&Instruction::LocalGet(2));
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
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::F64Load(mem_f64(8)));
                f.instruction(&Instruction::LocalSet(val_f64_local(pi)));
              }
              _ => {
                f.instruction(&Instruction::LocalGet(2));
                f.instruction(&Instruction::I32Load(mem_i32(8)));
                f.instruction(&Instruction::LocalSet(val_i32_local(pi)));
              }
            }
          }

          f.instruction(&Instruction::I32Const(e_layout.total_bytes));
          f.instruction(&Instruction::Call(io + FN_ALLOC));
          f.instruction(&Instruction::LocalTee(11));
          f.instruction(&Instruction::I32Const(e_layout.kind_and_size));
          f.instruction(&Instruction::I32Store(mem_i32(4)));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Const(v_idx as i32));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          for (pi, &pnode) in payloads.iter().enumerate() {
            f.instruction(&Instruction::LocalGet(11));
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
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(11));
          f.instruction(&Instruction::I32Store(mem_i32(8)));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::I32Const(0));
    }
    _ => unreachable!("non-nominal node dispatched to emit_decode_nominal"),
  }
  Ok(())
}
