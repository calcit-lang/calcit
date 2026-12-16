//! `List` construction, sorting, deduplication, and conversion helpers for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn emit_list_repeat(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    self.expect_arity("repeat", args, 2)?;
    let elem_ty = self.effective_type(&args[0]);
    let elem_vt = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = effective_ownership(args[0].ownership, elem_ty.as_ref()).is_heap_managed() && elem_vt == ValType::I32;
    let desc = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    let item_loc = self.alloc_local(elem_vt);
    self.emit_expr(&args[0])?;
    self.emit(Instruction::LocalSet(item_loc));

    let n_f64 = self.alloc_local(ValType::F64);
    self.emit_expr(&args[1])?;
    self.emit(Instruction::LocalSet(n_f64));
    self.emit_f64_require_finite(n_f64);

    let len_loc = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(n_f64));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Le);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::Else);
    self.emit(Instruction::LocalGet(n_f64));
    self.emit(Instruction::I32TruncF64S);
    self.emit(Instruction::End);
    self.emit(Instruction::LocalSet(len_loc));

    let list_ptr = self.emit_alloc_list_of_len(len_loc, desc);
    let idx = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(idx));

    self.emit(Instruction::Block(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(idx));
      self.emit(Instruction::LocalGet(len_loc));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      if elem_is_heap {
        self.emit_rc_dup(item_loc);
      }
      self.emit_slot_addr(list_ptr, idx, 3);
      self.emit(Instruction::LocalGet(item_loc));
      match elem_vt {
        ValType::F64 => self.emit(Instruction::F64Store(mem_f64(16))),
        _ => self.emit(Instruction::I32Store(mem_i32(16))),
      }

      self.emit_inc_i32(idx);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    self.emit(Instruction::End);
    self.block_depth -= 1;

    if elem_is_heap {
      self.emit_rc_drop(item_loc);
    }

    self.emit(Instruction::LocalGet(list_ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_range(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.is_empty() || args.len() > 3 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`range` expects 1..=3 arguments, got {}", args.len()),
      ));
    }
    let start_f = self.alloc_local(ValType::F64);
    let end_f = self.alloc_local(ValType::F64);
    let step_f = self.alloc_local(ValType::F64);

    if args.len() == 1 {
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::LocalSet(start_f));
      self.emit_expr(&args[0])?;
      self.emit(Instruction::LocalSet(end_f));
      self.emit(Instruction::F64Const(Ieee64::from(1.0)));
      self.emit(Instruction::LocalSet(step_f));
    } else if args.len() == 2 {
      self.emit_expr(&args[0])?;
      self.emit(Instruction::LocalSet(start_f));
      self.emit_expr(&args[1])?;
      self.emit(Instruction::LocalSet(end_f));
      self.emit(Instruction::F64Const(Ieee64::from(1.0)));
      self.emit(Instruction::LocalSet(step_f));
    } else {
      self.emit_expr(&args[0])?;
      self.emit(Instruction::LocalSet(start_f));
      self.emit_expr(&args[1])?;
      self.emit(Instruction::LocalSet(end_f));
      self.emit_expr(&args[2])?;
      self.emit(Instruction::LocalSet(step_f));
    }

    self.emit_f64_require_finite(start_f);
    self.emit_f64_require_finite(end_f);
    self.emit_f64_require_finite(step_f);

    self.emit(Instruction::LocalGet(start_f));
    self.emit(Instruction::LocalGet(end_f));
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let zero = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(zero));
      let empty = self.emit_alloc_list_of_len(zero, DESC_LIST_SCALAR);
      self.emit(Instruction::LocalGet(empty));
    }
    self.emit(Instruction::Else);
    {
      // Check step != 0 and step sign matches direction.
      self.emit(Instruction::LocalGet(step_f));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Eq);

      self.emit(Instruction::LocalGet(end_f));
      self.emit(Instruction::LocalGet(start_f));
      self.emit(Instruction::F64Gt);
      self.emit(Instruction::LocalGet(step_f));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32And);
      self.emit(Instruction::I32Or);

      self.emit(Instruction::LocalGet(end_f));
      self.emit(Instruction::LocalGet(start_f));
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::LocalGet(step_f));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Gt);
      self.emit(Instruction::I32And);
      self.emit(Instruction::I32Or);

      self.emit_trap_if();

      // Estimate length safely without `(end - start)` overflow across signs.
      let est_f = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalGet(start_f));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::LocalGet(end_f));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(start_f));
        self.emit(Instruction::F64Abs);
        self.emit(Instruction::LocalGet(step_f));
        self.emit(Instruction::F64Abs);
        self.emit(Instruction::F64Div);
        self.emit(Instruction::LocalGet(end_f));
        self.emit(Instruction::F64Abs);
        self.emit(Instruction::LocalGet(step_f));
        self.emit(Instruction::F64Abs);
        self.emit(Instruction::F64Div);
        self.emit(Instruction::F64Add);
        self.emit(Instruction::F64Ceil);
        self.emit(Instruction::LocalSet(est_f));
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(end_f));
        self.emit(Instruction::LocalGet(start_f));
        self.emit(Instruction::F64Sub);
        self.emit(Instruction::LocalGet(step_f));
        self.emit(Instruction::F64Div);
        self.emit(Instruction::F64Ceil);
        self.emit(Instruction::LocalSet(est_f));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(est_f));
      self.emit(Instruction::F64Const(Ieee64::from(16_777_216.0)));
      self.emit(Instruction::F64Le);
      self.emit(Instruction::I32Eqz);
      self.emit_trap_if();

      let cap_local = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(est_f));
      self.emit(Instruction::I32TruncSatF64U);
      self.emit(Instruction::LocalSet(cap_local));
      let list_ptr = self.emit_alloc_list_of_len(cap_local, DESC_LIST_SCALAR);
      self.emit(Instruction::LocalGet(list_ptr));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32Store(mem_i32(8)));

      let cur_f = self.alloc_local(ValType::F64);
      let next_f = self.alloc_local(ValType::F64);
      let len_i = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(start_f));
      self.emit(Instruction::LocalSet(cur_f));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(len_i));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(step_f));
        self.emit(Instruction::F64Const(Ieee64::from(0.0)));
        self.emit(Instruction::F64Gt);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(cur_f));
        self.emit(Instruction::LocalGet(end_f));
        self.emit(Instruction::F64Ge);
        self.emit(Instruction::Else);
        self.emit(Instruction::LocalGet(cur_f));
        self.emit(Instruction::LocalGet(end_f));
        self.emit(Instruction::F64Le);
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(len_i));
        self.emit(Instruction::I32Const(16_777_216));
        self.emit(Instruction::I32GeU);
        self.emit_trap_if();

        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::I32Const(DESC_LIST_SCALAR));
        self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
        self.emit(Instruction::LocalSet(list_ptr));

        self.emit_slot_addr(list_ptr, len_i, 3);
        self.emit(Instruction::LocalGet(cur_f));
        self.emit(Instruction::F64Store(mem_f64(16)));

        self.emit(Instruction::LocalGet(len_i));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalTee(len_i));
        let new_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(new_len));
        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::LocalGet(new_len));
        self.emit(Instruction::I32Store(mem_i32(8)));

        self.emit(Instruction::LocalGet(cur_f));
        self.emit(Instruction::LocalGet(step_f));
        self.emit(Instruction::F64Add);
        self.emit(Instruction::LocalTee(next_f));
        self.emit(Instruction::LocalGet(cur_f));
        self.emit(Instruction::F64Eq);
        self.emit_trap_if();

        self.emit(Instruction::LocalGet(next_f));
        self.emit(Instruction::LocalSet(cur_f));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(list_ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_sort(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.is_empty() || args.len() > 2 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`sort` expects 1 or 2 arguments, got {}", args.len()),
      ));
    }
    let xs_eff = self.effective_type(&args[0]);
    let raw_elem = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Number));
    let elem_ty = if let Some(cmp_expr) = args.get(1)
      && let Some(sig) = self.effective_type(cmp_expr).resolve_to_fn()
      && let Some(p0) = sig.arg_types.first()
    {
      merge_type_evidence(&raw_elem, p0)
    } else {
      raw_elem
    };
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(&args[0])?;
    let src_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(src_tmp));

    let fn_tmp = if let Some(cmp_expr) = args.get(1) {
      self.emit_expr(cmp_expr)?;
      let f = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(f));
      Some(f)
    } else {
      None
    };

    let len_tmp = self.emit_load_collection_len(src_tmp);

    let dst = self.emit_alloc_list_of_len(len_tmp, desc_id);
    let i_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let v = self.alloc_local(elem_val_ty);
      self.emit_slot_addr(src_tmp, i_tmp, 3);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(v));
      if elem_is_heap {
        self.emit_rc_dup(v);
      }
      self.emit_slot_addr(dst, i_tmp, 3);
      self.emit(Instruction::LocalGet(v));
      self.emit_store_slot(16, elem_val_ty);

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(src_tmp);

    // Stable insertion sort on `dst`
    let j_tmp = self.alloc_local(ValType::I32);
    let left_v = self.alloc_local(elem_val_ty);
    let right_v = self.alloc_local(elem_val_ty);
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalSet(j_tmp));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(left_v));

        self.emit_slot_addr(dst, j_tmp, 3);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(right_v));

        if let Some(f_local) = fn_tmp {
          let sig_idx = self.intern_sig(vec![ValType::I32, elem_val_ty, elem_val_ty], vec![ValType::F64]);
          if elem_is_heap {
            self.emit_rc_dup(left_v);
            self.emit_rc_dup(right_v);
          }
          self.emit_rc_dup(f_local);
          self.emit(Instruction::LocalGet(f_local));
          self.emit(Instruction::LocalGet(left_v));
          self.emit(Instruction::LocalGet(right_v));
          self.emit(Instruction::LocalGet(f_local));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::CallIndirect {
            type_index: sig_idx,
            table_index: 0,
          });
          self.emit(Instruction::F64Const(Ieee64::from(0.0)));
          self.emit(Instruction::F64Gt);
        } else if elem_val_ty == ValType::F64 {
          // Order NaN strictly after all non-NaN numbers: `(left > right) || (is_nan(left) && !is_nan(right))`.
          self.emit(Instruction::LocalGet(left_v));
          self.emit(Instruction::LocalGet(right_v));
          self.emit(Instruction::F64Gt);
          self.emit(Instruction::LocalGet(left_v));
          self.emit(Instruction::LocalGet(left_v));
          self.emit(Instruction::F64Ne);
          self.emit(Instruction::LocalGet(right_v));
          self.emit(Instruction::LocalGet(right_v));
          self.emit(Instruction::F64Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);
        } else if matches!(elem_ty.as_ref(), CalcitTypeAnnotation::String | CalcitTypeAnnotation::Buffer) {
          let la = self.alloc_local(ValType::I32);
          let lb = self.alloc_local(ValType::I32);
          let mlen = self.alloc_local(ValType::I32);
          let k = self.alloc_local(ValType::I32);
          let gt = self.alloc_local(ValType::I32);
          let eq = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(left_v));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalSet(la));
          self.emit(Instruction::LocalGet(right_v));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalSet(lb));
          self.emit(Instruction::LocalGet(la));
          self.emit(Instruction::LocalGet(lb));
          self.emit(Instruction::LocalGet(la));
          self.emit(Instruction::LocalGet(lb));
          self.emit(Instruction::I32LtU);
          self.emit(Instruction::Select);
          self.emit(Instruction::LocalSet(mlen));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(k));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(gt));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(eq));
          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(k));
            self.emit(Instruction::LocalGet(mlen));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            let ba = self.alloc_local(ValType::I32);
            let bb = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalGet(left_v));
            self.emit(Instruction::LocalGet(k));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Load8U(mem_u8(12)));
            self.emit(Instruction::LocalSet(ba));
            self.emit(Instruction::LocalGet(right_v));
            self.emit(Instruction::LocalGet(k));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Load8U(mem_u8(12)));
            self.emit(Instruction::LocalSet(bb));

            self.emit(Instruction::LocalGet(ba));
            self.emit(Instruction::LocalGet(bb));
            self.emit(Instruction::I32Ne);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::LocalGet(ba));
            self.emit(Instruction::LocalGet(bb));
            self.emit(Instruction::I32GtU);
            self.emit(Instruction::LocalSet(gt));
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(eq));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit_inc_i32(k);
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(eq));
          self.emit(Instruction::If(BlockType::Result(ValType::I32)));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(la));
          self.emit(Instruction::LocalGet(lb));
          self.emit(Instruction::I32GtU);
          self.emit(Instruction::Else);
          self.emit(Instruction::LocalGet(gt));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        } else {
          self.emit(Instruction::LocalGet(left_v));
          self.emit(Instruction::LocalGet(right_v));
          self.emit(Instruction::I32GtS);
        }

        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(right_v));
        self.emit_store_slot(16, elem_val_ty);

        self.emit_slot_addr(dst, j_tmp, 3);
        self.emit(Instruction::LocalGet(left_v));
        self.emit_store_slot(16, elem_val_ty);

        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(j_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    if let Some(f_local) = fn_tmp {
      self.emit_rc_drop(f_local);
    }
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_sort_by(
    &mut self,
    xs_expr: &PerceusExpr,
    key_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let key_eff = self.effective_type(key_expr);
    let raw_elem = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Number));

    // Support `:field` tag selector (both static literal and runtime `:tag`) on `List<Struct>`.
    if matches!(key_eff.as_ref(), CalcitTypeAnnotation::Tag)
      && let Ok(s_layout) = self.resolve_struct_layout(None, raw_elem.as_ref(), None).cloned()
    {
      let static_field_idx = if let PerceusExprKind::Literal(TypedLiteral::Tag(field_tag)) = &key_expr.kind {
        let Some((f_idx, _)) = s_layout.fields.iter().enumerate().find(|(_, f)| &f.tag == field_tag) else {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!(
              "unknown struct field `:{}` for `sort-by` on `{}` in Perceus RC WASM backend",
              field_tag.ref_str(),
              s_layout.base_key
            ),
          ));
        };
        Some(f_idx)
      } else {
        None
      };

      let elem_val_ty = wasm_val_type(raw_elem.as_ref());
      let elem_is_heap = classify_ownership(raw_elem.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
      let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

      self.emit_expr(xs_expr)?;
      let src_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(src_tmp));
      self.emit_expr(key_expr)?;
      let tag_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tag_tmp));

      if static_field_idx.is_none() {
        // Validate that runtime tag matches one of the struct's fields; trap if unknown.
        let valid_tag = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(valid_tag));
        for &tid in &s_layout.field_tag_ids {
          self.emit(Instruction::LocalGet(tag_tmp));
          self.emit(Instruction::I32Const(tid));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(valid_tag));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        self.emit(Instruction::LocalGet(valid_tag));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit_rc_drop(src_tmp);
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }

      let len_tmp = self.emit_load_collection_len(src_tmp);

      let dst = self.emit_alloc_list_of_len(len_tmp, desc_id);
      let i_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        let v = self.alloc_local(elem_val_ty);
        self.emit_slot_addr(src_tmp, i_tmp, 3);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(v));
        if elem_is_heap {
          self.emit_rc_dup(v);
        }
        self.emit_slot_addr(dst, i_tmp, 3);
        self.emit(Instruction::LocalGet(v));
        self.emit_store_slot(16, elem_val_ty);

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit_rc_drop(src_tmp);

      let j_tmp = self.alloc_local(ValType::I32);
      let left_v = self.alloc_local(elem_val_ty);
      let right_v = self.alloc_local(elem_val_ty);
      let is_gt = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalSet(j_tmp));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(j_tmp));
          self.emit(Instruction::I32Eqz);
          self.emit(Instruction::BrIf(1));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(j_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit_load_slot(16, elem_val_ty);
          self.emit(Instruction::LocalSet(left_v));

          self.emit_slot_addr(dst, j_tmp, 3);
          self.emit_load_slot(16, elem_val_ty);
          self.emit(Instruction::LocalSet(right_v));

          if let Some(f_idx) = static_field_idx {
            let field = &s_layout.fields[f_idx];
            let field_offset = s_layout.field_offset(f_idx);
            let key_ty =
              resolve_struct_field_eff_type(raw_elem.as_ref(), field.tag.ref_str(), Some(f_idx)).unwrap_or_else(|| field.ty.clone());
            let left_k = self.alloc_local(field.val_type);
            let right_k = self.alloc_local(field.val_type);
            self.emit(Instruction::LocalGet(left_v));
            self.emit_load_slot(field_offset, field.val_type);
            self.emit(Instruction::LocalSet(left_k));
            self.emit(Instruction::LocalGet(right_v));
            self.emit_load_slot(field_offset, field.val_type);
            self.emit(Instruction::LocalSet(right_k));
            self.emit_gt_locals(key_ty.as_ref(), left_k, right_k);
            self.emit(Instruction::LocalSet(is_gt));
          } else {
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(is_gt));
            let mut open = 0usize;
            for (f_idx, field) in s_layout.fields.iter().enumerate() {
              let tid = s_layout.field_tag_ids[f_idx];
              let field_offset = s_layout.field_offset(f_idx);
              let key_ty =
                resolve_struct_field_eff_type(raw_elem.as_ref(), field.tag.ref_str(), Some(f_idx)).unwrap_or_else(|| field.ty.clone());
              self.emit(Instruction::LocalGet(tag_tmp));
              self.emit(Instruction::I32Const(tid));
              self.emit(Instruction::I32Eq);
              self.emit(Instruction::If(BlockType::Empty));
              self.block_depth += 1;
              open += 1;
              let left_k = self.alloc_local(field.val_type);
              let right_k = self.alloc_local(field.val_type);
              self.emit(Instruction::LocalGet(left_v));
              self.emit_load_slot(field_offset, field.val_type);
              self.emit(Instruction::LocalSet(left_k));
              self.emit(Instruction::LocalGet(right_v));
              self.emit_load_slot(field_offset, field.val_type);
              self.emit(Instruction::LocalSet(right_k));
              self.emit_gt_locals(key_ty.as_ref(), left_k, right_k);
              self.emit(Instruction::LocalSet(is_gt));
              self.emit(Instruction::Else);
            }
            for _ in 0..open {
              self.emit(Instruction::End);
              self.block_depth -= 1;
            }
          }

          self.emit(Instruction::LocalGet(is_gt));
          self.emit(Instruction::I32Eqz);
          self.emit(Instruction::BrIf(1));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(j_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(right_v));
          self.emit_store_slot(16, elem_val_ty);

          self.emit_slot_addr(dst, j_tmp, 3);
          self.emit(Instruction::LocalGet(left_v));
          self.emit_store_slot(16, elem_val_ty);

          self.emit(Instruction::LocalGet(j_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(j_tmp));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(dst));
      return Ok(());
    }

    let fn_sig = key_eff.resolve_to_fn().ok_or_else(|| {
      PerceusCodegenError::new(
        self.owner,
        format!("unsupported `sort-by` key selector `{key_eff:?}` in Perceus RC WASM backend"),
      )
    })?;
    let elem_ty = fn_sig
      .arg_types
      .first()
      .map(|p0| merge_type_evidence(&raw_elem, p0))
      .unwrap_or(raw_elem);
    let key_ty = if matches!(fn_sig.return_type.as_ref(), CalcitTypeAnnotation::TypeVar(_)) {
      elem_ty.clone()
    } else {
      fn_sig.return_type.clone()
    };
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
    let key_val_ty = wasm_val_type(key_ty.as_ref());
    let key_is_heap = classify_ownership(key_ty.as_ref()).is_heap_managed() && key_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
    let keys_desc_id = if key_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let src_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(src_tmp));

    self.emit_expr(key_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.emit_load_collection_len(src_tmp);

    // Precompute `key_fn(elem)` once per element (O(n) calls) into a parallel `keys_list`.
    let dst = self.emit_alloc_list_of_len(len_tmp, desc_id);
    let keys_list = self.emit_alloc_list_of_len(len_tmp, keys_desc_id);
    let sig_idx = self.intern_sig(vec![ValType::I32, elem_val_ty], vec![key_val_ty]);
    let i_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let v = self.alloc_local(elem_val_ty);
      self.emit_slot_addr(src_tmp, i_tmp, 3);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(v));
      if elem_is_heap {
        self.emit_rc_dup(v);
      }
      self.emit_slot_addr(dst, i_tmp, 3);
      self.emit(Instruction::LocalGet(v));
      self.emit_store_slot(16, elem_val_ty);

      if elem_is_heap {
        self.emit_rc_dup(v);
      }
      self.emit_rc_dup(fn_tmp);
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(v));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      let k = self.alloc_local(key_val_ty);
      self.emit(Instruction::LocalSet(k));
      self.emit_slot_addr(keys_list, i_tmp, 3);
      self.emit(Instruction::LocalGet(k));
      self.emit_store_slot(16, key_val_ty);

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(src_tmp);
    self.emit_rc_drop(fn_tmp);

    // Stable insertion sort on `dst` and `keys_list` comparing precomputed `left_k > right_k`.
    let j_tmp = self.alloc_local(ValType::I32);
    let left_v = self.alloc_local(elem_val_ty);
    let right_v = self.alloc_local(elem_val_ty);
    let left_k = self.alloc_local(key_val_ty);
    let right_k = self.alloc_local(key_val_ty);
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalSet(j_tmp));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(keys_list));
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, key_val_ty);
        self.emit(Instruction::LocalSet(left_k));

        self.emit_slot_addr(keys_list, j_tmp, 3);
        self.emit_load_slot(16, key_val_ty);
        self.emit(Instruction::LocalSet(right_k));

        self.emit_gt_locals(key_ty.as_ref(), left_k, right_k);
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(left_v));

        self.emit_slot_addr(dst, j_tmp, 3);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(right_v));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(right_v));
        self.emit_store_slot(16, elem_val_ty);

        self.emit_slot_addr(dst, j_tmp, 3);
        self.emit(Instruction::LocalGet(left_v));
        self.emit_store_slot(16, elem_val_ty);

        self.emit(Instruction::LocalGet(keys_list));
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(right_k));
        self.emit_store_slot(16, key_val_ty);

        self.emit_slot_addr(keys_list, j_tmp, 3);
        self.emit(Instruction::LocalGet(left_k));
        self.emit_store_slot(16, key_val_ty);

        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(j_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(keys_list);
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_join_string(
    &mut self,
    xs_expr: &PerceusExpr,
    sep_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::String));
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));
    self.emit_expr(sep_expr)?;
    let sep_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(sep_tmp));

    let len_tmp = self.emit_load_collection_len(xs_tmp);

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let acc = self.emit_alloc_bytes_of_len(zero, DESC_STRING);

    let i_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit_rc_dup(sep_tmp);
        self.emit(Instruction::LocalGet(acc));
        self.emit(Instruction::LocalGet(sep_tmp));
        self.emit(Instruction::Call(FN_STR_CONCAT));
        self.emit(Instruction::LocalSet(acc));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let elem_tmp = self.alloc_local(elem_val_ty);
      self.emit_slot_addr(xs_tmp, i_tmp, 3);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(elem_tmp));
      if elem_is_heap {
        self.emit_rc_dup(elem_tmp);
      }
      let item_str = self.emit_local_to_str(elem_tmp, elem_ty.as_ref(), true, true)?;
      self.emit(Instruction::LocalGet(acc));
      self.emit(Instruction::LocalGet(item_str));
      self.emit(Instruction::Call(FN_STR_CONCAT));
      self.emit(Instruction::LocalSet(acc));

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(xs_tmp);
    self.emit_rc_drop(sep_tmp);
    self.emit(Instruction::LocalGet(acc));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_distinct(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    list_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let list_eff = self.effective_type(list_expr);
    let elem_ty = extract_list_elem_type(list_eff.as_ref())
      .or_else(|| extract_list_elem_type(expr_ty))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_vt = wasm_val_type(elem_ty.as_ref());
    let elem_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_vt == ValType::I32;
    let list_desc = if elem_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(list_expr)?;
    let list_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(list_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let out_list = self.emit_alloc_list_of_len(zero, list_desc);

    let i_tmp = self.alloc_local(ValType::I32);
    let elem_tmp = self.alloc_local(elem_vt);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit_slot_addr(list_tmp, i_tmp, 3);
      self.emit_load_slot(16, elem_vt);
      self.emit(Instruction::LocalSet(elem_tmp));

      self.emit_set_find_index_with_depth(out_list, elem_tmp, elem_ty.as_ref(), 0)?;
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32LtS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        if elem_heap {
          self.emit_rc_dup(elem_tmp);
        }
        let old_len = self.emit_load_collection_len(out_list);
        self.emit(Instruction::LocalGet(out_list));
        self.emit(Instruction::I32Const(list_desc));
        self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
        self.emit(Instruction::LocalTee(out_list));
        self.emit(Instruction::LocalGet(old_len));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit_store_slot(16, elem_vt);
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(list_tmp);
    self.emit(Instruction::LocalGet(out_list));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_to_set(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    list_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let list_eff = self.effective_type(list_expr);
    let elem_ty = extract_list_elem_type(list_eff.as_ref())
      .or_else(|| extract_set_elem_type(expr_ty))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
    let set_desc = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    self.emit_expr(list_expr)?;
    let list_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(list_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let acc_set = self.emit_alloc_list_of_len(zero, set_desc);

    let i_tmp = self.alloc_local(ValType::I32);
    let elem_tmp = self.alloc_local(elem_val_ty);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit_slot_addr(list_tmp, i_tmp, 3);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(elem_tmp));
      if elem_is_heap {
        self.emit_rc_dup(elem_tmp);
      }

      let next_set = self.emit_set_include_one(acc_set, elem_tmp, elem_ty.as_ref())?;
      self.emit(Instruction::LocalGet(next_set));
      self.emit(Instruction::LocalSet(acc_set));

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(list_tmp);
    self.emit(Instruction::LocalGet(acc_set));
    Ok(())
  }
}
