//! Higher-order `Map` combinator lowering helpers for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn emit_map_filter(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();
    let (k_ty, v_ty) = extract_map_kv_types(map_eff.as_ref())
      .or_else(|| extract_map_kv_types(expr_ty))
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    let pair_ty = fn_sig
      .as_ref()
      .and_then(|s| s.arg_types.first().cloned())
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k_ty.clone(), v_ty.clone()]))));
    let k_vt = wasm_val_type(k_ty.as_ref());
    let v_vt = wasm_val_type(v_ty.as_ref());
    let k_heap = classify_ownership(k_ty.as_ref()).is_heap_managed() && k_vt == ValType::I32;
    let v_heap = classify_ownership(v_ty.as_ref()).is_heap_managed() && v_vt == ValType::I32;
    let map_desc = map_desc_id(k_heap, v_heap);

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.emit_load_collection_len(map_tmp);

    let dst_tmp = self.emit_alloc_map_of_len(len_tmp, map_desc);
    let sig_idx = self.intern_sig(vec![ValType::I32, ValType::I32], vec![ValType::I32]);

    let i_tmp = self.alloc_local(ValType::I32);
    let out_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(out_len));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let entry = self.alloc_local(ValType::I32);
      let k_tmp = self.alloc_local(k_vt);
      let v_tmp = self.alloc_local(v_vt);
      self.emit_slot_addr(map_tmp, i_tmp, 4);
      self.emit(Instruction::LocalSet(entry));

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(16, k_vt);
      self.emit(Instruction::LocalSet(k_tmp));
      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(24, v_vt);
      self.emit(Instruction::LocalSet(v_tmp));

      if k_heap {
        self.emit_rc_dup(k_tmp);
      }
      if v_heap {
        self.emit_rc_dup(v_tmp);
      }

      let pair_as_list = extract_list_elem_type(pair_ty.as_ref()).is_some();
      let pair_ptr = if !pair_as_list && let Ok(s_layout) = self.resolve_struct_layout(None, pair_ty.as_ref(), None) {
        let p = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(s_layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(p));
        self.emit(Instruction::I32Const(s_layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));
        if s_layout.base_key == "calcit.core/Tuple" {
          self.emit(Instruction::LocalGet(p));
          self.emit(Instruction::I32Const(2));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(p));
          self.emit(Instruction::I32Const(2));
          self.emit(Instruction::I32Store(mem_i32(12)));
        }
        self.emit(Instruction::LocalGet(p));
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit_store_slot(s_layout.field_offset(0), k_vt);
        self.emit(Instruction::LocalGet(p));
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit_store_slot(s_layout.field_offset(1), v_vt);
        p
      } else {
        let two = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::LocalSet(two));
        let p_desc = if k_heap || v_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let p = self.emit_alloc_list_of_len(two, p_desc);
        self.emit(Instruction::LocalGet(p));
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit_store_slot(16, k_vt);
        self.emit(Instruction::LocalGet(p));
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit_store_slot(24, v_vt);
        p
      };

      self.emit_rc_dup(fn_tmp);
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(pair_ptr));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });

      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        if k_heap {
          self.emit_rc_dup(k_tmp);
        }
        if v_heap {
          self.emit_rc_dup(v_tmp);
        }
        let dst_entry = self.alloc_local(ValType::I32);
        self.emit_slot_addr(dst_tmp, out_len, 4);
        self.emit(Instruction::LocalSet(dst_entry));

        self.emit(Instruction::LocalGet(dst_entry));
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit_store_slot(16, k_vt);
        self.emit(Instruction::LocalGet(dst_entry));
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit_store_slot(24, v_vt);

        self.emit_inc_i32(out_len);
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(dst_tmp));
    self.emit(Instruction::LocalGet(out_len));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit_rc_drop(fn_tmp);
    self.emit_rc_drop(map_tmp);
    self.emit(Instruction::LocalGet(dst_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_foldl(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
    init_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let init_eff = self.effective_type(init_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();
    let (k_ty, v_ty) = extract_map_kv_types(map_eff.as_ref())
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    let k_val_ty = wasm_val_type(k_ty.as_ref());
    let v_val_ty = wasm_val_type(v_ty.as_ref());
    let k_is_heap = classify_ownership(k_ty.as_ref()).is_heap_managed() && k_val_ty == ValType::I32;
    let v_is_heap = classify_ownership(v_ty.as_ref()).is_heap_managed() && v_val_ty == ValType::I32;

    let pair_ty = fn_sig
      .as_ref()
      .and_then(|sig| sig.arg_types.get(1).cloned())
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k_ty.clone(), v_ty.clone()]))));
    let pair_as_list_elem = extract_list_elem_type(pair_ty.as_ref());
    let pair_struct_layout = if pair_as_list_elem.is_none() {
      self.resolve_struct_layout(None, pair_ty.as_ref(), None).ok()
    } else {
      None
    };

    let mut acc_ty = merge_type_evidence(&Arc::new(expr_ty.clone()), &init_eff);
    if let Some(sig) = &fn_sig {
      acc_ty = merge_type_evidence(&acc_ty, &sig.return_type);
      if let Some(p0) = sig.arg_types.first() {
        acc_ty = merge_type_evidence(&acc_ty, p0);
      }
    }
    let acc_val_ty = wasm_val_type(acc_ty.as_ref());

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    self.emit_expr(init_expr)?;
    let acc_tmp = self.alloc_local(acc_val_ty);
    self.emit(Instruction::LocalSet(acc_tmp));

    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.emit_load_collection_len(map_tmp);

    let sig_idx = self.intern_sig(vec![ValType::I32, acc_val_ty, ValType::I32], vec![acc_val_ty]);
    let i_tmp = self.alloc_local(ValType::I32);
    let k_tmp = self.alloc_local(k_val_ty);
    let v_tmp = self.alloc_local(v_val_ty);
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

      let entry = self.alloc_local(ValType::I32);
      self.emit_slot_addr(map_tmp, i_tmp, 4);
      self.emit(Instruction::LocalSet(entry));

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(16, k_val_ty);
      self.emit(Instruction::LocalSet(k_tmp));
      if k_is_heap {
        self.emit_rc_dup(k_tmp);
      }

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(24, v_val_ty);
      self.emit(Instruction::LocalSet(v_tmp));
      if v_is_heap {
        self.emit_rc_dup(v_tmp);
      }

      let pair_ptr = if let Some(s_layout) = pair_struct_layout {
        let p = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(s_layout.total_bytes));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(p));
        self.emit(Instruction::I32Const(s_layout.kind_and_size));
        self.emit(Instruction::I32Store(mem_i32(4)));
        if s_layout.base_key == "calcit.core/Tuple" {
          self.emit(Instruction::LocalGet(p));
          self.emit(Instruction::I32Const(2));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(p));
          self.emit(Instruction::I32Const(2));
          self.emit(Instruction::I32Store(mem_i32(12)));
        }
        self.emit(Instruction::LocalGet(p));
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit_store_slot(s_layout.field_offset(0), k_val_ty);
        self.emit(Instruction::LocalGet(p));
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit_store_slot(s_layout.field_offset(1), v_val_ty);
        p
      } else {
        let two = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::LocalSet(two));
        let p_desc = if k_is_heap || v_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let p = self.emit_alloc_list_of_len(two, p_desc);
        self.emit(Instruction::LocalGet(p));
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit_store_slot(16, k_val_ty);
        self.emit(Instruction::LocalGet(p));
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit_store_slot(24, v_val_ty);
        p
      };

      self.emit_rc_dup(fn_tmp);
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(acc_tmp));
      self.emit(Instruction::LocalGet(pair_ptr));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      self.emit(Instruction::LocalSet(acc_tmp));

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(fn_tmp);
    self.emit_rc_drop(map_tmp);
    self.emit(Instruction::LocalGet(acc_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_fold_kv(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
    init_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let init_eff = self.effective_type(init_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();
    let (raw_k, raw_v) = extract_map_kv_types(map_eff.as_ref())
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    let k_ty = if let Some(sig) = &fn_sig
      && let Some(p1) = sig.arg_types.get(1)
    {
      merge_type_evidence(&raw_k, p1)
    } else {
      raw_k
    };
    let v_ty = if let Some(sig) = &fn_sig
      && let Some(p2) = sig.arg_types.get(2)
    {
      merge_type_evidence(&raw_v, p2)
    } else {
      raw_v
    };
    let k_vt = wasm_val_type(k_ty.as_ref());
    let v_vt = wasm_val_type(v_ty.as_ref());
    let k_heap = classify_ownership(k_ty.as_ref()).is_heap_managed() && k_vt == ValType::I32;
    let v_heap = classify_ownership(v_ty.as_ref()).is_heap_managed() && v_vt == ValType::I32;

    let mut acc_ty = merge_type_evidence(&Arc::new(expr_ty.clone()), &init_eff);
    if let Some(sig) = &fn_sig {
      acc_ty = merge_type_evidence(&acc_ty, &sig.return_type);
      if let Some(p0) = sig.arg_types.first() {
        acc_ty = merge_type_evidence(&acc_ty, p0);
      }
    }
    let acc_vt = wasm_val_type(acc_ty.as_ref());

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    self.emit_expr(init_expr)?;
    let acc_tmp = self.alloc_local(acc_vt);
    self.emit(Instruction::LocalSet(acc_tmp));

    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.emit_load_collection_len(map_tmp);

    let sig_idx = self.intern_sig(vec![ValType::I32, acc_vt, k_vt, v_vt], vec![acc_vt]);
    let i_tmp = self.alloc_local(ValType::I32);
    let k_tmp = self.alloc_local(k_vt);
    let v_tmp = self.alloc_local(v_vt);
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

      let entry = self.alloc_local(ValType::I32);
      self.emit_slot_addr(map_tmp, i_tmp, 4);
      self.emit(Instruction::LocalSet(entry));

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(16, k_vt);
      self.emit(Instruction::LocalSet(k_tmp));
      if k_heap {
        self.emit_rc_dup(k_tmp);
      }

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(24, v_vt);
      self.emit(Instruction::LocalSet(v_tmp));
      if v_heap {
        self.emit_rc_dup(v_tmp);
      }

      self.emit_rc_dup(fn_tmp);
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(acc_tmp));
      self.emit(Instruction::LocalGet(k_tmp));
      self.emit(Instruction::LocalGet(v_tmp));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      self.emit(Instruction::LocalSet(acc_tmp));

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(fn_tmp);
    self.emit_rc_drop(map_tmp);
    self.emit(Instruction::LocalGet(acc_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_filter_map_kv(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff
      .resolve_to_fn()
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "`filter-map-kv` requires function callback"))?;
    let (raw_in_k, raw_in_v) = extract_map_kv_types(map_eff.as_ref())
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    let in_k_ty = fn_sig
      .arg_types
      .first()
      .map(|p| merge_type_evidence(&raw_in_k, p))
      .unwrap_or(raw_in_k);
    let in_v_ty = fn_sig
      .arg_types
      .get(1)
      .map(|p| merge_type_evidence(&raw_in_v, p))
      .unwrap_or(raw_in_v);
    let in_k_vt = wasm_val_type(in_k_ty.as_ref());
    let in_v_vt = wasm_val_type(in_v_ty.as_ref());
    let in_k_heap = classify_ownership(in_k_ty.as_ref()).is_heap_managed() && in_k_vt == ValType::I32;
    let in_v_heap = classify_ownership(in_v_ty.as_ref()).is_heap_managed() && in_v_vt == ValType::I32;

    if matches!(fn_sig.return_type.as_ref(), CalcitTypeAnnotation::Never) {
      self.emit_expr(map_expr)?;
      let map_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(map_tmp));
      self.emit_expr(fn_expr)?;
      let cb_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(cb_tmp));
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        // Invoke the callback on the first entry so its side effects and raise execute.
        let k_tmp = self.alloc_local(in_k_vt);
        self.emit(Instruction::LocalGet(map_tmp));
        self.emit_load_slot(16, in_k_vt);
        self.emit(Instruction::LocalSet(k_tmp));
        if in_k_heap {
          self.emit_rc_dup(k_tmp);
        }
        let v_tmp = self.alloc_local(in_v_vt);
        self.emit(Instruction::LocalGet(map_tmp));
        self.emit_load_slot(24, in_v_vt);
        self.emit(Instruction::LocalSet(v_tmp));
        if in_v_heap {
          self.emit_rc_dup(v_tmp);
        }
        let type_idx = self.intern_sig(vec![ValType::I32, in_k_vt, in_v_vt], vec![ValType::I32]);
        self.emit(Instruction::LocalGet(cb_tmp));
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit(Instruction::LocalGet(cb_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: type_idx,
          table_index: 0,
        });
        self.emit(Instruction::Drop);
        self.emit(Instruction::Unreachable);
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      if !map_expr.borrowed {
        self.emit_rc_drop(map_tmp);
      }
      if !fn_expr.borrowed {
        self.emit_rc_drop(cb_tmp);
      }
      let zero = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(zero));
      let out = self.emit_alloc_map_of_len(zero, DESC_MAP_SS);
      self.emit(Instruction::LocalGet(out));
      return Ok(());
    }

    let decision_layout = self.resolve_enum_layout(None, fn_sig.return_type.as_ref(), None)?;
    let keep_idx = decision_layout
      .resolve_variant_index(&EdnTag::new("keep"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "MapEntryDecision missing `:keep`"))?;
    let (raw_out_k, raw_out_v) =
      extract_map_kv_types(expr_ty).unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    let out_k_ty = decision_layout.variants[keep_idx]
      .payload_types
      .first()
      .map(|t| merge_type_evidence(&raw_out_k, t))
      .unwrap_or(raw_out_k);
    let out_v_ty = decision_layout.variants[keep_idx]
      .payload_types
      .get(1)
      .map(|t| merge_type_evidence(&raw_out_v, t))
      .unwrap_or(raw_out_v);
    let out_k_vt = wasm_val_type(out_k_ty.as_ref());
    let out_v_vt = wasm_val_type(out_v_ty.as_ref());
    let out_k_heap = classify_ownership(out_k_ty.as_ref()).is_heap_managed() && out_k_vt == ValType::I32;
    let out_v_heap = classify_ownership(out_v_ty.as_ref()).is_heap_managed() && out_v_vt == ValType::I32;

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));
    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.emit_load_collection_len(map_tmp);

    let out_desc = map_desc_id(out_k_heap, out_v_heap);
    let out_kind = (MIN_ALLOC_BYTES << 16) | (out_desc & 0xFFFF);
    let out_map = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(MIN_ALLOC_BYTES));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(out_map));
    self.emit(Instruction::I32Const(out_kind));
    self.emit(Instruction::I32Store(mem_i32(4)));
    self.emit(Instruction::LocalGet(out_map));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(out_map));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Store(mem_i32(12)));

    let sig_idx = self.intern_sig(vec![ValType::I32, in_k_vt, in_v_vt], vec![ValType::I32]);
    let i_tmp = self.alloc_local(ValType::I32);
    let dec_ptr = self.alloc_local(ValType::I32);
    let k_in = self.alloc_local(in_k_vt);
    let v_in = self.alloc_local(in_v_vt);
    let k_out = self.alloc_local(out_k_vt);
    let v_out = self.alloc_local(out_v_vt);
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

      let entry = self.alloc_local(ValType::I32);
      self.emit_slot_addr(map_tmp, i_tmp, 4);
      self.emit(Instruction::LocalSet(entry));

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(16, in_k_vt);
      self.emit(Instruction::LocalSet(k_in));
      if in_k_heap {
        self.emit_rc_dup(k_in);
      }
      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(24, in_v_vt);
      self.emit(Instruction::LocalSet(v_in));
      if in_v_heap {
        self.emit_rc_dup(v_in);
      }

      self.emit_rc_dup(fn_tmp);
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(k_in));
      self.emit(Instruction::LocalGet(v_in));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      self.emit(Instruction::LocalTee(dec_ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32Const(keep_idx as i32));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(dec_ptr));
        self.emit_load_slot(EnumLayout::payload_offset(0), out_k_vt);
        self.emit(Instruction::LocalSet(k_out));
        if out_k_heap {
          self.emit_rc_dup(k_out);
        }
        self.emit(Instruction::LocalGet(dec_ptr));
        self.emit_load_slot(EnumLayout::payload_offset(1), out_v_vt);
        self.emit(Instruction::LocalSet(v_out));
        if out_v_heap {
          self.emit_rc_dup(v_out);
        }
        let next_map = self.emit_map_put_kv(out_map, k_out, v_out, out_k_ty.as_ref(), out_v_ty.as_ref(), false)?;
        self.emit(Instruction::LocalGet(next_map));
        self.emit(Instruction::LocalSet(out_map));
        let _ = out_map;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit_rc_drop(dec_ptr);

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(map_tmp);
    self.emit_rc_drop(fn_tmp);
    self.emit(Instruction::LocalGet(out_map));
    Ok(())
  }
}
