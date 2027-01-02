//! Core `Map` lowering helpers for [`FnCodegen`] backed by the 32-way Perceus HAMT runtime.

use super::*;

impl<'a> FnCodegen<'a> {
  /// Inserts or overwrites `(key_local, val_local)` into `map_local` (consuming `map_local`,
  /// `key_local`, and `val_local`), returning a local holding the resulting `Map` pointer.
  pub(in crate::perceus_codegen) fn emit_map_put_kv(
    &mut self,
    map_local: u32,
    key_local: u32,
    val_local: u32,
    key_ty: &CalcitTypeAnnotation,
    val_ty: &CalcitTypeAnnotation,
    count_reuse: bool,
  ) -> Result<u32, PerceusCodegenError> {
    let key_val_ty = wasm_val_type(key_ty);
    let val_val_ty = wasm_val_type(val_ty);
    let desc_id = map_desc_id(
      classify_ownership(key_ty).is_heap_managed(),
      classify_ownership(val_ty).is_heap_managed(),
    );
    let flags = hamt_map_flags(key_ty, val_ty);

    let hash_tmp = self.alloc_local(ValType::I32);
    self.emit_borrowed_hash(key_ty, key_local, 0)?;
    self.emit(Instruction::LocalSet(hash_tmp));

    let out_map = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(map_local));
    self.emit(Instruction::I32Const(desc_id));
    self.emit_push_slot_i64(key_local, key_val_ty);
    self.emit_push_slot_i64(val_local, val_val_ty);
    self.emit(Instruction::LocalGet(hash_tmp));
    self.emit(Instruction::I32Const(flags));
    self.emit(Instruction::I32Const(i32::from(count_reuse)));
    self.emit(Instruction::Call(FN_HAMT_MAP_ASSOC));
    self.emit(Instruction::LocalSet(out_map));
    Ok(out_map)
  }

  /// Removes `key_local` from `map_local` (consuming `map_local`, borrowing `key_local`),
  /// returning a local holding the resulting `Map` pointer.
  pub(in crate::perceus_codegen) fn emit_map_dissoc_one(
    &mut self,
    map_local: u32,
    key_local: u32,
    key_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let key_vt = wasm_val_type(key_ty);
    let key_mode = hamt_slot_mode(key_ty);
    let hash_tmp = self.alloc_local(ValType::I32);
    self.emit_borrowed_hash(key_ty, key_local, 0)?;
    self.emit(Instruction::LocalSet(hash_tmp));

    let out_map = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(map_local));
    self.emit_push_slot_i64(key_local, key_vt);
    self.emit(Instruction::LocalGet(hash_tmp));
    self.emit(Instruction::I32Const(key_mode));
    self.emit(Instruction::Call(FN_HAMT_MAP_DISSOC));
    self.emit(Instruction::LocalSet(out_map));
    Ok(out_map)
  }

  pub(in crate::perceus_codegen) fn emit_map_literal(
    &mut self,
    map_ty: &CalcitTypeAnnotation,
    fallback_key_ty: &CalcitTypeAnnotation,
    fallback_val_ty: &CalcitTypeAnnotation,
    entries: &[(&PerceusExpr, &PerceusExpr)],
  ) -> Result<(), PerceusCodegenError> {
    let (mut k_acc, mut v_acc) =
      extract_map_kv_types(map_ty).unwrap_or_else(|| (Arc::new(fallback_key_ty.clone()), Arc::new(fallback_val_ty.clone())));
    k_acc = merge_type_evidence(&k_acc, &Arc::new(fallback_key_ty.clone()));
    v_acc = merge_type_evidence(&v_acc, &Arc::new(fallback_val_ty.clone()));
    for &(k_expr, v_expr) in entries {
      let k_eff = self.effective_type(k_expr);
      let v_eff = self.effective_type(v_expr);
      k_acc = merge_type_evidence(&k_acc, &k_eff);
      v_acc = merge_type_evidence(&v_acc, &v_eff);
    }

    let k_val_ty = wasm_val_type(k_acc.as_ref());
    let v_val_ty = wasm_val_type(v_acc.as_ref());
    let mut evaluated: Vec<(u32, u32)> = Vec::with_capacity(entries.len());
    for &(k_expr, v_expr) in entries {
      self.emit_expr_coerced(k_expr, k_acc.as_ref())?;
      let k_tmp = self.alloc_local(k_val_ty);
      self.emit(Instruction::LocalSet(k_tmp));

      self.emit_expr_coerced(v_expr, v_acc.as_ref())?;
      let v_tmp = self.alloc_local(v_val_ty);
      self.emit(Instruction::LocalSet(v_tmp));

      evaluated.push((k_tmp, v_tmp));
    }

    let desc_id = map_desc_id(
      classify_ownership(k_acc.as_ref()).is_heap_managed(),
      classify_ownership(v_acc.as_ref()).is_heap_managed(),
    );
    let mut ptr = self.emit_alloc_empty_hamt(desc_id);
    for (k_tmp, v_tmp) in evaluated {
      ptr = self.emit_map_put_kv(ptr, k_tmp, v_tmp, k_acc.as_ref(), v_acc.as_ref(), false)?;
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_assoc(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
    kv_args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let (mut k_acc, mut v_acc) = extract_map_kv_types(map_eff.as_ref())
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    if let Some((ek, ev)) = extract_map_kv_types(expr_ty) {
      k_acc = merge_type_evidence(&k_acc, &ek);
      v_acc = merge_type_evidence(&v_acc, &ev);
    }
    for pair in kv_args.as_chunks::<2>().0 {
      let k_eff = self.effective_type(&pair[0]);
      let v_eff = self.effective_type(&pair[1]);
      k_acc = merge_type_evidence(&k_acc, &k_eff);
      v_acc = merge_type_evidence(&v_acc, &v_eff);
    }

    let k_val_ty = wasm_val_type(k_acc.as_ref());
    let v_val_ty = wasm_val_type(v_acc.as_ref());

    self.emit_expr(map_expr)?;
    let mut map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    let mut evaluated = Vec::with_capacity(kv_args.len() / 2);
    for pair in kv_args.as_chunks::<2>().0 {
      self.emit_expr_coerced(&pair[0], k_acc.as_ref())?;
      let k_tmp = self.alloc_local(k_val_ty);
      self.emit(Instruction::LocalSet(k_tmp));

      let v_eff = self.effective_type(&pair[1]);
      let v_expr_vt = wasm_val_type(v_eff.as_ref());
      let v_tmp = self.alloc_local(v_val_ty);
      if v_expr_vt == ValType::I32 && v_val_ty == ValType::F64 {
        self.emit_expr(&pair[1])?;
        let bx = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(bx));
        self.emit(Instruction::F64Load(mem_f64(16)));
        self.emit(Instruction::LocalSet(v_tmp));
        self.emit_rc_drop(bx);
      } else {
        self.emit_expr_coerced(&pair[1], v_acc.as_ref())?;
        self.emit(Instruction::LocalSet(v_tmp));
      }

      evaluated.push((k_tmp, v_tmp));
    }

    for (k_tmp, v_tmp) in evaluated {
      map_tmp = self.emit_map_put_kv(map_tmp, k_tmp, v_tmp, k_acc.as_ref(), v_acc.as_ref(), true)?;
    }

    self.emit(Instruction::LocalGet(map_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_dissoc(
    &mut self,
    map_expr: &PerceusExpr,
    key_exprs: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let mut k_acc = extract_map_kv_types(map_eff.as_ref())
      .map(|(k, _)| k)
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    for k_expr in key_exprs {
      let k_eff = self.effective_type(k_expr);
      k_acc = merge_type_evidence(&k_acc, &k_eff);
    }

    let k_val_ty = wasm_val_type(k_acc.as_ref());
    let k_is_heap = classify_ownership(k_acc.as_ref()).is_heap_managed();

    self.emit_expr(map_expr)?;
    let mut map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    let mut k_tmps = Vec::with_capacity(key_exprs.len());
    for k_expr in key_exprs {
      self.emit_expr_coerced(k_expr, k_acc.as_ref())?;
      let tmp = self.alloc_local(k_val_ty);
      self.emit(Instruction::LocalSet(tmp));
      k_tmps.push(tmp);
    }

    for k_tmp in k_tmps {
      map_tmp = self.emit_map_dissoc_one(map_tmp, k_tmp, k_acc.as_ref())?;
      if k_is_heap {
        self.emit_rc_drop(k_tmp);
      }
    }

    self.emit(Instruction::LocalGet(map_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_contains(
    &mut self,
    map_expr: &PerceusExpr,
    key_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let key_eff = self.effective_type(key_expr);
    let raw_k = extract_map_kv_types(map_eff.as_ref())
      .map(|(k, _)| k)
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let merged_k = merge_type_evidence(&raw_k, &key_eff);
    let k_val_ty = wasm_val_type(merged_k.as_ref());
    let k_is_heap = classify_ownership(merged_k.as_ref()).is_heap_managed();

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    self.emit_expr_coerced(key_expr, merged_k.as_ref())?;
    let k_tmp = self.alloc_local(k_val_ty);
    self.emit(Instruction::LocalSet(k_tmp));

    self.emit_map_find_entry(map_tmp, k_tmp, merged_k.as_ref())?;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Ne);
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(res_tmp));

    if k_is_heap {
      self.emit_rc_drop(k_tmp);
    }
    self.emit_rc_drop(map_tmp);
    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_get_optional(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
    key_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let key_eff = self.effective_type(key_expr);
    let (raw_k, raw_v) = extract_map_kv_types(map_eff.as_ref())
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    let merged_k = merge_type_evidence(&raw_k, &key_eff);
    let k_val_ty = wasm_val_type(merged_k.as_ref());
    let k_is_heap = classify_ownership(merged_k.as_ref()).is_heap_managed();

    let fallback_opt;
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      fallback_opt = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![raw_v]));
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some` variant"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none` variant"))?;
    let (val_val_ty, val_own) = opt_layout.variants[some_idx]
      .payloads
      .first()
      .copied()
      .unwrap_or((ValType::I32, RcOwnershipClass::HeapManaged));

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    self.emit_expr_coerced(key_expr, merged_k.as_ref())?;
    let k_tmp = self.alloc_local(k_val_ty);
    self.emit(Instruction::LocalSet(k_tmp));

    let ep_tmp = self.alloc_local(ValType::I32);
    self.emit_map_find_entry(map_tmp, k_tmp, merged_k.as_ref())?;
    self.emit(Instruction::LocalTee(ep_tmp));

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      if k_is_heap {
        self.emit_rc_drop(k_tmp);
      }
      let val_tmp = self.alloc_local(val_val_ty);
      self.emit(Instruction::LocalGet(ep_tmp));
      self.emit_load_slot(8, val_val_ty);
      self.emit(Instruction::LocalSet(val_tmp));

      if val_own.is_heap_managed() {
        self.emit_rc_dup(val_tmp);
      }
      self.emit_rc_drop(map_tmp);

      let opt_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(opt_ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit_store_slot(EnumLayout::payload_offset(0), val_val_ty);

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      if k_is_heap {
        self.emit_rc_drop(k_tmp);
      }
      self.emit_rc_drop(map_tmp);

      let opt_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(opt_ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_tag_get_optional(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
    tag_name: &str,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let raw_v = extract_map_kv_types(map_eff.as_ref())
      .map(|(_, v)| v)
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));

    let fallback_opt;
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      fallback_opt = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![raw_v]));
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some` variant"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none` variant"))?;
    let (val_val_ty, val_own) = opt_layout.variants[some_idx]
      .payloads
      .first()
      .copied()
      .unwrap_or((ValType::I32, RcOwnershipClass::HeapManaged));

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    let tag_id = self.registry.tag_ids.get(tag_name).copied().unwrap_or(0);
    let k_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(tag_id));
    self.emit(Instruction::LocalSet(k_tmp));

    let ep_tmp = self.alloc_local(ValType::I32);
    self.emit_map_find_entry(map_tmp, k_tmp, &CalcitTypeAnnotation::Tag)?;
    self.emit(Instruction::LocalTee(ep_tmp));

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let val_tmp = self.alloc_local(val_val_ty);
      self.emit(Instruction::LocalGet(ep_tmp));
      self.emit_load_slot(8, val_val_ty);
      self.emit(Instruction::LocalSet(val_tmp));

      if val_own.is_heap_managed() {
        self.emit_rc_dup(val_tmp);
      }
      self.emit_rc_drop(map_tmp);

      let opt_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(opt_ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit_store_slot(EnumLayout::payload_offset(0), val_val_ty);

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit_rc_drop(map_tmp);

      let opt_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(opt_ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_merge(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_map_variadic_merge(expr_ty, &[a_expr, b_expr])
  }

  pub(in crate::perceus_codegen) fn emit_map_variadic_merge(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    args: &[&PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let (mut k_acc, mut v_acc) =
      extract_map_kv_types(expr_ty).unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    let mut tmps = Vec::with_capacity(args.len());
    for &arg in args {
      let eff = self.effective_type(arg);
      if let Some((kt, vt)) = extract_map_kv_types(eff.as_ref()) {
        k_acc = merge_type_evidence(&k_acc, &kt);
        v_acc = merge_type_evidence(&v_acc, &vt);
      }
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      tmps.push(tmp);
    }
    let k_val_ty = wasm_val_type(k_acc.as_ref());
    let v_val_ty = wasm_val_type(v_acc.as_ref());
    let k_is_heap = classify_ownership(k_acc.as_ref()).is_heap_managed() && k_val_ty == ValType::I32;
    let v_is_heap = classify_ownership(v_acc.as_ref()).is_heap_managed() && v_val_ty == ValType::I32;
    let desc_id = map_desc_id(k_is_heap, v_is_heap);

    let acc = tmps[0];
    for &rhs in &tmps[1..] {
      let cursor = self.alloc_local(ValType::I32);
      let entry_addr = self.alloc_local(ValType::I32);
      let k_tmp = self.alloc_local(k_val_ty);
      let v_tmp = self.alloc_local(v_val_ty);

      self.emit(Instruction::LocalGet(rhs));
      self.emit(Instruction::Call(FN_HAMT_ITER_INIT));
      self.emit(Instruction::LocalSet(cursor));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(cursor));
        self.emit(Instruction::Call(FN_HAMT_ITER_NEXT));
        self.emit(Instruction::LocalTee(entry_addr));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(entry_addr));
        self.emit_load_slot(0, k_val_ty);
        self.emit(Instruction::LocalSet(k_tmp));

        self.emit(Instruction::LocalGet(entry_addr));
        self.emit_load_slot(8, v_val_ty);
        self.emit(Instruction::LocalSet(v_tmp));

        if k_is_heap {
          self.emit_rc_dup(k_tmp);
        }
        if v_is_heap {
          self.emit_rc_dup(v_tmp);
        }

        // Reuse the stored 32-bit hash & flags directly from `rhs`'s HAMT entry!
        self.emit(Instruction::LocalGet(acc));
        self.emit(Instruction::I32Const(desc_id));
        self.emit_push_slot_i64(k_tmp, k_val_ty);
        self.emit_push_slot_i64(v_tmp, v_val_ty);
        self.emit(Instruction::LocalGet(entry_addr));
        self.emit(Instruction::I32Load(mem_i32(16)));
        self.emit(Instruction::LocalGet(entry_addr));
        self.emit(Instruction::I32Load(mem_i32(20)));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Call(FN_HAMT_MAP_ASSOC));
        self.emit(Instruction::LocalSet(acc));

        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::Call(FN_FREE));
      self.emit_rc_drop(rhs);
    }
    self.emit(Instruction::LocalGet(acc));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_includes(
    &mut self,
    map_expr: &PerceusExpr,
    val_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let val_eff = self.effective_type(val_expr);
    let map_v_ty = extract_map_kv_types(map_eff.as_ref())
      .map(|(_, vt)| merge_type_evidence(&vt, &val_eff))
      .unwrap_or_else(|| val_eff.clone());
    let val_wasm_ty = wasm_val_type(map_v_ty.as_ref());
    let val_is_heap = classify_ownership(map_v_ty.as_ref()).is_heap_managed() && val_wasm_ty == ValType::I32;

    if wasm_val_type(val_eff.as_ref()) != val_wasm_ty {
      self.emit_expr(map_expr)?;
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit_expr(val_expr)?;
      if classify_ownership(val_eff.as_ref()).is_heap_managed() && wasm_val_type(val_eff.as_ref()) == ValType::I32 {
        self.emit(Instruction::Call(FN_RC_DROP));
      } else {
        self.emit(Instruction::Drop);
      }
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));
    self.emit_expr(val_expr)?;
    let needle = self.alloc_local(val_wasm_ty);
    self.emit(Instruction::LocalSet(needle));

    let cursor = self.alloc_local(ValType::I32);
    let ep = self.alloc_local(ValType::I32);
    let found = self.alloc_local(ValType::I32);
    let cur_v = self.alloc_local(val_wasm_ty);
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_HAMT_ITER_INIT));
    self.emit(Instruction::LocalSet(cursor));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(found));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::Call(FN_HAMT_ITER_NEXT));
      self.emit(Instruction::LocalTee(ep));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(ep));
      self.emit_load_slot(8, val_wasm_ty);
      self.emit(Instruction::LocalSet(cur_v));

      self.emit_borrowed_equals(map_v_ty.as_ref(), cur_v, needle, 0)?;
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(found));
      self.emit(Instruction::Br(2));
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(cursor));
    self.emit(Instruction::Call(FN_FREE));
    self.emit_rc_drop(map_tmp);
    if val_is_heap {
      self.emit_rc_drop(needle);
    }
    self.emit(Instruction::LocalGet(found));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_keys(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let key_ty = extract_map_kv_types(map_eff.as_ref())
      .map(|(kt, _)| kt)
      .or_else(|| extract_set_elem_type(expr_ty))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let k_vt = wasm_val_type(key_ty.as_ref());
    let k_is_heap = classify_ownership(key_ty.as_ref()).is_heap_managed() && k_vt == ValType::I32;
    let set_desc = if k_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    let out_set = self.emit_alloc_empty_hamt(set_desc);
    let cursor = self.alloc_local(ValType::I32);
    let ep = self.alloc_local(ValType::I32);
    let k_tmp = self.alloc_local(k_vt);
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_HAMT_ITER_INIT));
    self.emit(Instruction::LocalSet(cursor));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::Call(FN_HAMT_ITER_NEXT));
      self.emit(Instruction::LocalTee(ep));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(ep));
      self.emit_load_slot(0, k_vt);
      self.emit(Instruction::LocalSet(k_tmp));
      if k_is_heap {
        self.emit_rc_dup(k_tmp);
      }

      self.emit(Instruction::LocalGet(out_set));
      self.emit(Instruction::I32Const(set_desc));
      self.emit_push_slot_i64(k_tmp, k_vt);
      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(16)));
      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(20)));
      self.emit(Instruction::I32Const(0xFF));
      self.emit(Instruction::I32And);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::Call(FN_HAMT_SET_INCLUDE));
      self.emit(Instruction::LocalSet(out_set));

      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(cursor));
    self.emit(Instruction::Call(FN_FREE));
    self.emit_rc_drop(map_tmp);
    self.emit(Instruction::LocalGet(out_set));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_to_pairs(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
    as_set: bool,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let (k_ty, v_ty) = extract_map_kv_types(map_eff.as_ref())
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    let k_val_ty = wasm_val_type(k_ty.as_ref());
    let v_val_ty = wasm_val_type(v_ty.as_ref());
    let k_is_heap = classify_ownership(k_ty.as_ref()).is_heap_managed() && k_val_ty == ValType::I32;
    let v_is_heap = classify_ownership(v_ty.as_ref()).is_heap_managed() && v_val_ty == ValType::I32;

    let fallback_pair = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k_ty, v_ty])));
    let pair_ty = if as_set {
      extract_set_elem_type(expr_ty).unwrap_or(fallback_pair)
    } else {
      extract_list_elem_type(expr_ty).unwrap_or(fallback_pair)
    };
    let pair_as_list_elem = extract_list_elem_type(pair_ty.as_ref());
    let pair_struct_layout = if pair_as_list_elem.is_none() {
      Some(self.resolve_struct_layout(None, pair_ty.as_ref(), None)?)
    } else {
      None
    };

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let out_ptr = if as_set {
      self.emit_alloc_empty_hamt(DESC_SET_HEAP)
    } else {
      self.emit_alloc_list_of_len(len_tmp, DESC_LIST_HEAP)
    };
    let cursor = self.alloc_local(ValType::I32);
    let entry = self.alloc_local(ValType::I32);
    let i_tmp = self.alloc_local(ValType::I32);
    let k_tmp = self.alloc_local(k_val_ty);
    let v_tmp = self.alloc_local(v_val_ty);
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_HAMT_ITER_INIT));
    self.emit(Instruction::LocalSet(cursor));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::Call(FN_HAMT_ITER_NEXT));
      self.emit(Instruction::LocalTee(entry));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(0, k_val_ty);
      self.emit(Instruction::LocalSet(k_tmp));
      if k_is_heap {
        self.emit_rc_dup(k_tmp);
      }

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(8, v_val_ty);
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

      if as_set {
        let next = self.emit_set_include_one(out_ptr, pair_ptr, pair_ty.as_ref())?;
        self.emit(Instruction::LocalGet(next));
        self.emit(Instruction::LocalSet(out_ptr));
      } else {
        self.emit_slot_addr(out_ptr, i_tmp, 3);
        self.emit(Instruction::LocalGet(pair_ptr));
        self.emit(Instruction::I32Store(mem_i32(16)));
        self.emit_inc_i32(i_tmp);
      }

      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(cursor));
    self.emit(Instruction::Call(FN_FREE));
    self.emit_rc_drop(map_tmp);
    self.emit(Instruction::LocalGet(out_ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_vals(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let val_ty = extract_map_kv_types(map_eff.as_ref())
      .map(|(_, vt)| vt)
      .or_else(|| extract_list_elem_type(expr_ty))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let v_vt = wasm_val_type(val_ty.as_ref());
    let v_is_heap = classify_ownership(val_ty.as_ref()).is_heap_managed() && v_vt == ValType::I32;
    let list_desc = if v_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let out_ptr = self.emit_alloc_list_of_len(len_tmp, list_desc);
    let cursor = self.alloc_local(ValType::I32);
    let ep = self.alloc_local(ValType::I32);
    let i_tmp = self.alloc_local(ValType::I32);
    let elem_tmp = self.alloc_local(v_vt);
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_HAMT_ITER_INIT));
    self.emit(Instruction::LocalSet(cursor));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::Call(FN_HAMT_ITER_NEXT));
      self.emit(Instruction::LocalTee(ep));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(ep));
      self.emit_load_slot(8, v_vt);
      self.emit(Instruction::LocalSet(elem_tmp));
      if v_is_heap {
        self.emit_rc_dup(elem_tmp);
      }

      self.emit_slot_addr(out_ptr, i_tmp, 3);
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit_store_slot(16, v_vt);

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(cursor));
    self.emit(Instruction::Call(FN_FREE));
    self.emit_rc_drop(map_tmp);
    self.emit(Instruction::LocalGet(out_ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_key_set_diff(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
    want_common: bool,
  ) -> Result<(), PerceusCodegenError> {
    let a_eff = self.effective_type(a_expr);
    let key_ty = extract_map_kv_types(a_eff.as_ref())
      .map(|(kt, _)| kt)
      .or_else(|| extract_set_elem_type(expr_ty))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let key_vt = wasm_val_type(key_ty.as_ref());
    let key_is_heap = classify_ownership(key_ty.as_ref()).is_heap_managed() && key_vt == ValType::I32;
    let set_desc = if key_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    self.emit_expr(a_expr)?;
    let a_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(a_tmp));

    self.emit_expr(b_expr)?;
    let b_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(b_tmp));

    let out_set = self.emit_alloc_empty_hamt(set_desc);
    let cursor = self.alloc_local(ValType::I32);
    let ep = self.alloc_local(ValType::I32);
    let k_tmp = self.alloc_local(key_vt);
    self.emit(Instruction::LocalGet(a_tmp));
    self.emit(Instruction::Call(FN_HAMT_ITER_INIT));
    self.emit(Instruction::LocalSet(cursor));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::Call(FN_HAMT_ITER_NEXT));
      self.emit(Instruction::LocalTee(ep));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(ep));
      self.emit_load_slot(0, key_vt);
      self.emit(Instruction::LocalSet(k_tmp));

      self.emit(Instruction::LocalGet(b_tmp));
      self.emit_push_slot_i64(k_tmp, key_vt);
      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(16)));
      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(20)));
      self.emit(Instruction::I32Const(0xFF));
      self.emit(Instruction::I32And);
      self.emit(Instruction::Call(FN_HAMT_MAP_GET));
      if !want_common {
        self.emit(Instruction::I32Eqz);
      }
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        if key_is_heap {
          self.emit_rc_dup(k_tmp);
        }
        self.emit(Instruction::LocalGet(out_set));
        self.emit(Instruction::I32Const(set_desc));
        self.emit_push_slot_i64(k_tmp, key_vt);
        self.emit(Instruction::LocalGet(ep));
        self.emit(Instruction::I32Load(mem_i32(16)));
        self.emit(Instruction::LocalGet(ep));
        self.emit(Instruction::I32Load(mem_i32(20)));
        self.emit(Instruction::I32Const(0xFF));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Call(FN_HAMT_SET_INCLUDE));
        self.emit(Instruction::LocalSet(out_set));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(cursor));
    self.emit(Instruction::Call(FN_FREE));
    self.emit_rc_drop(a_tmp);
    self.emit_rc_drop(b_tmp);
    self.emit(Instruction::LocalGet(out_set));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_diff_new(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let a_eff = self.effective_type(a_expr);
    let (k_ty, v_ty) = extract_map_kv_types(a_eff.as_ref())
      .or_else(|| extract_map_kv_types(expr_ty))
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    let k_vt = wasm_val_type(k_ty.as_ref());
    let v_vt = wasm_val_type(v_ty.as_ref());
    let k_heap = classify_ownership(k_ty.as_ref()).is_heap_managed() && k_vt == ValType::I32;
    let v_heap = classify_ownership(v_ty.as_ref()).is_heap_managed() && v_vt == ValType::I32;
    let m_desc = map_desc_id(k_heap, v_heap);

    self.emit_expr(a_expr)?;
    let a_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(a_tmp));

    self.emit_expr(b_expr)?;
    let b_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(b_tmp));

    let out_map = self.emit_alloc_empty_hamt(m_desc);
    let cursor = self.alloc_local(ValType::I32);
    let entry = self.alloc_local(ValType::I32);
    let k_tmp = self.alloc_local(k_vt);
    let v_tmp = self.alloc_local(v_vt);
    self.emit(Instruction::LocalGet(a_tmp));
    self.emit(Instruction::Call(FN_HAMT_ITER_INIT));
    self.emit(Instruction::LocalSet(cursor));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::Call(FN_HAMT_ITER_NEXT));
      self.emit(Instruction::LocalTee(entry));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(0, k_vt);
      self.emit(Instruction::LocalSet(k_tmp));

      self.emit(Instruction::LocalGet(b_tmp));
      self.emit_push_slot_i64(k_tmp, k_vt);
      self.emit(Instruction::LocalGet(entry));
      self.emit(Instruction::I32Load(mem_i32(16)));
      self.emit(Instruction::LocalGet(entry));
      self.emit(Instruction::I32Load(mem_i32(20)));
      self.emit(Instruction::I32Const(0xFF));
      self.emit(Instruction::I32And);
      self.emit(Instruction::Call(FN_HAMT_MAP_GET));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(entry));
        self.emit_load_slot(8, v_vt);
        self.emit(Instruction::LocalSet(v_tmp));
        if k_heap {
          self.emit_rc_dup(k_tmp);
        }
        if v_heap {
          self.emit_rc_dup(v_tmp);
        }
        self.emit(Instruction::LocalGet(out_map));
        self.emit(Instruction::I32Const(m_desc));
        self.emit_push_slot_i64(k_tmp, k_vt);
        self.emit_push_slot_i64(v_tmp, v_vt);
        self.emit(Instruction::LocalGet(entry));
        self.emit(Instruction::I32Load(mem_i32(16)));
        self.emit(Instruction::LocalGet(entry));
        self.emit(Instruction::I32Load(mem_i32(20)));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Call(FN_HAMT_MAP_ASSOC));
        self.emit(Instruction::LocalSet(out_map));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(cursor));
    self.emit(Instruction::Call(FN_FREE));
    self.emit_rc_drop(a_tmp);
    self.emit_rc_drop(b_tmp);
    self.emit(Instruction::LocalGet(out_map));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_diff_triple(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let a_eff = self.effective_type(a_expr);
    let b_eff = self.effective_type(b_expr);
    let (k_ty, va_ty) = extract_map_kv_types(a_eff.as_ref())
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    let (_, vb_ty) = extract_map_kv_types(b_eff.as_ref()).unwrap_or_else(|| (k_ty.clone(), va_ty.clone()));
    let k_vt = wasm_val_type(k_ty.as_ref());
    let va_vt = wasm_val_type(va_ty.as_ref());
    let vb_vt = wasm_val_type(vb_ty.as_ref());
    let k_heap = classify_ownership(k_ty.as_ref()).is_heap_managed() && k_vt == ValType::I32;
    let va_heap = classify_ownership(va_ty.as_ref()).is_heap_managed() && va_vt == ValType::I32;
    let vb_heap = classify_ownership(vb_ty.as_ref()).is_heap_managed() && vb_vt == ValType::I32;
    let set_desc = if k_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };
    let new_map_desc = map_desc_id(k_heap, vb_heap);

    let fallback_triple = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k_ty, va_ty, vb_ty])));
    let triple_ty = if let CalcitTypeAnnotation::Tuple(items) = expr_ty
      && let Some(common_list_ty) = items.get(2)
      && let Some(et) = extract_list_elem_type(common_list_ty.as_ref())
    {
      et
    } else {
      fallback_triple
    };
    let triple_as_list = extract_list_elem_type(triple_ty.as_ref()).is_some();
    let triple_struct_layout = if !triple_as_list {
      Some(self.resolve_struct_layout(None, triple_ty.as_ref(), None)?)
    } else {
      None
    };
    let outer_layout = self.resolve_struct_layout(None, expr_ty, None).ok();

    self.emit_expr(a_expr)?;
    let a_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(a_tmp));

    self.emit_expr(b_expr)?;
    let b_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(b_tmp));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let drop_keys = self.emit_alloc_empty_hamt(set_desc);
    let new_diff = self.emit_alloc_empty_hamt(new_map_desc);
    let common_list = self.emit_alloc_list_of_len(zero, DESC_LIST_HEAP);

    // Pass 1 over `a`: populate `drop_keys` (missing in `b`) and `common_list` (present in `b`).
    let cursor = self.alloc_local(ValType::I32);
    let entry_a = self.alloc_local(ValType::I32);
    let entry_b = self.alloc_local(ValType::I32);
    let k_tmp = self.alloc_local(k_vt);
    let va_tmp = self.alloc_local(va_vt);
    let vb_tmp = self.alloc_local(vb_vt);

    self.emit(Instruction::LocalGet(a_tmp));
    self.emit(Instruction::Call(FN_HAMT_ITER_INIT));
    self.emit(Instruction::LocalSet(cursor));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::Call(FN_HAMT_ITER_NEXT));
      self.emit(Instruction::LocalTee(entry_a));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(entry_a));
      self.emit_load_slot(0, k_vt);
      self.emit(Instruction::LocalSet(k_tmp));

      self.emit(Instruction::LocalGet(b_tmp));
      self.emit_push_slot_i64(k_tmp, k_vt);
      self.emit(Instruction::LocalGet(entry_a));
      self.emit(Instruction::I32Load(mem_i32(16)));
      self.emit(Instruction::LocalGet(entry_a));
      self.emit(Instruction::I32Load(mem_i32(20)));
      self.emit(Instruction::I32Const(0xFF));
      self.emit(Instruction::I32And);
      self.emit(Instruction::Call(FN_HAMT_MAP_GET));
      self.emit(Instruction::LocalTee(entry_b));
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(entry_a));
        self.emit_load_slot(8, va_vt);
        self.emit(Instruction::LocalSet(va_tmp));

        self.emit(Instruction::LocalGet(entry_b));
        self.emit_load_slot(8, vb_vt);
        self.emit(Instruction::LocalSet(vb_tmp));

        if k_heap {
          self.emit_rc_dup(k_tmp);
        }
        if va_heap {
          self.emit_rc_dup(va_tmp);
        }
        if vb_heap {
          self.emit_rc_dup(vb_tmp);
        }

        let triple_ptr = if let Some(s_layout) = triple_struct_layout {
          let p = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(s_layout.total_bytes));
          self.emit(Instruction::Call(FN_ALLOC));
          self.emit(Instruction::LocalTee(p));
          self.emit(Instruction::I32Const(s_layout.kind_and_size));
          self.emit(Instruction::I32Store(mem_i32(4)));
          if s_layout.base_key == "calcit.core/Tuple" {
            self.emit(Instruction::LocalGet(p));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Store(mem_i32(8)));
            self.emit(Instruction::LocalGet(p));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Store(mem_i32(12)));
          }
          self.emit(Instruction::LocalGet(p));
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit_store_slot(s_layout.field_offset(0), k_vt);
          self.emit(Instruction::LocalGet(p));
          self.emit(Instruction::LocalGet(va_tmp));
          self.emit_store_slot(s_layout.field_offset(1), va_vt);
          self.emit(Instruction::LocalGet(p));
          self.emit(Instruction::LocalGet(vb_tmp));
          self.emit_store_slot(s_layout.field_offset(2), vb_vt);
          p
        } else {
          let three = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::LocalSet(three));
          let t_desc = if k_heap || va_heap || vb_heap {
            DESC_LIST_HEAP
          } else {
            DESC_LIST_SCALAR
          };
          let p = self.emit_alloc_list_of_len(three, t_desc);
          self.emit(Instruction::LocalGet(p));
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit_store_slot(16, k_vt);
          self.emit(Instruction::LocalGet(p));
          self.emit(Instruction::LocalGet(va_tmp));
          self.emit_store_slot(24, va_vt);
          self.emit(Instruction::LocalGet(p));
          self.emit(Instruction::LocalGet(vb_tmp));
          self.emit_store_slot(32, vb_vt);
          p
        };

        let old_len = self.emit_load_collection_len(common_list);
        self.emit(Instruction::LocalGet(common_list));
        self.emit(Instruction::I32Const(DESC_LIST_HEAP));
        self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
        self.emit(Instruction::LocalTee(common_list));
        self.emit(Instruction::LocalGet(old_len));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(triple_ptr));
        self.emit(Instruction::I32Store(mem_i32(16)));
      }
      self.emit(Instruction::Else);
      {
        if k_heap {
          self.emit_rc_dup(k_tmp);
        }
        self.emit(Instruction::LocalGet(drop_keys));
        self.emit(Instruction::I32Const(set_desc));
        self.emit_push_slot_i64(k_tmp, k_vt);
        self.emit(Instruction::LocalGet(entry_a));
        self.emit(Instruction::I32Load(mem_i32(16)));
        self.emit(Instruction::LocalGet(entry_a));
        self.emit(Instruction::I32Load(mem_i32(20)));
        self.emit(Instruction::I32Const(0xFF));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Call(FN_HAMT_SET_INCLUDE));
        self.emit(Instruction::LocalSet(drop_keys));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;
    self.emit(Instruction::LocalGet(cursor));
    self.emit(Instruction::Call(FN_FREE));

    // Pass 2 over `b`: populate `new_diff` (entries in `b` missing from `a`).
    self.emit(Instruction::LocalGet(b_tmp));
    self.emit(Instruction::Call(FN_HAMT_ITER_INIT));
    self.emit(Instruction::LocalSet(cursor));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::Call(FN_HAMT_ITER_NEXT));
      self.emit(Instruction::LocalTee(entry_b));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(entry_b));
      self.emit_load_slot(0, k_vt);
      self.emit(Instruction::LocalSet(k_tmp));

      self.emit(Instruction::LocalGet(a_tmp));
      self.emit_push_slot_i64(k_tmp, k_vt);
      self.emit(Instruction::LocalGet(entry_b));
      self.emit(Instruction::I32Load(mem_i32(16)));
      self.emit(Instruction::LocalGet(entry_b));
      self.emit(Instruction::I32Load(mem_i32(20)));
      self.emit(Instruction::I32Const(0xFF));
      self.emit(Instruction::I32And);
      self.emit(Instruction::Call(FN_HAMT_MAP_GET));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(entry_b));
        self.emit_load_slot(8, vb_vt);
        self.emit(Instruction::LocalSet(vb_tmp));
        if k_heap {
          self.emit_rc_dup(k_tmp);
        }
        if vb_heap {
          self.emit_rc_dup(vb_tmp);
        }
        self.emit(Instruction::LocalGet(new_diff));
        self.emit(Instruction::I32Const(new_map_desc));
        self.emit_push_slot_i64(k_tmp, k_vt);
        self.emit_push_slot_i64(vb_tmp, vb_vt);
        self.emit(Instruction::LocalGet(entry_b));
        self.emit(Instruction::I32Load(mem_i32(16)));
        self.emit(Instruction::LocalGet(entry_b));
        self.emit(Instruction::I32Load(mem_i32(20)));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Call(FN_HAMT_MAP_ASSOC));
        self.emit(Instruction::LocalSet(new_diff));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(cursor));
    self.emit(Instruction::Call(FN_FREE));
    self.emit_rc_drop(a_tmp);
    self.emit_rc_drop(b_tmp);

    if let Some(s_layout) = outer_layout {
      let out = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(s_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(out));
      self.emit(Instruction::I32Const(s_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      if s_layout.base_key == "calcit.core/Tuple" {
        self.emit(Instruction::LocalGet(out));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Store(mem_i32(8)));
        self.emit(Instruction::LocalGet(out));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Store(mem_i32(12)));
      }
      self.emit(Instruction::LocalGet(out));
      self.emit(Instruction::LocalGet(drop_keys));
      self.emit(Instruction::I32Store(mem_i32(s_layout.field_offset(0))));
      self.emit(Instruction::LocalGet(out));
      self.emit(Instruction::LocalGet(new_diff));
      self.emit(Instruction::I32Store(mem_i32(s_layout.field_offset(1))));
      self.emit(Instruction::LocalGet(out));
      self.emit(Instruction::LocalGet(common_list));
      self.emit(Instruction::I32Store(mem_i32(s_layout.field_offset(2))));
      self.emit(Instruction::LocalGet(out));
    } else {
      let three = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::LocalSet(three));
      let out = self.emit_alloc_list_of_len(three, DESC_LIST_HEAP);
      self.emit(Instruction::LocalGet(out));
      self.emit(Instruction::LocalGet(drop_keys));
      self.emit(Instruction::I32Store(mem_i32(16)));
      self.emit(Instruction::LocalGet(out));
      self.emit(Instruction::LocalGet(new_diff));
      self.emit(Instruction::I32Store(mem_i32(24)));
      self.emit(Instruction::LocalGet(out));
      self.emit(Instruction::LocalGet(common_list));
      self.emit(Instruction::I32Store(mem_i32(32)));
      self.emit(Instruction::LocalGet(out));
    }
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_map_destruct(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    map_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let (k_ty, v_ty) = extract_map_kv_types(map_eff.as_ref())
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    let k_vt = wasm_val_type(k_ty.as_ref());
    let v_vt = wasm_val_type(v_ty.as_ref());
    let k_heap = classify_ownership(k_ty.as_ref()).is_heap_managed() && k_vt == ValType::I32;
    let v_heap = classify_ownership(v_ty.as_ref()).is_heap_managed() && v_vt == ValType::I32;

    let out_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let none_idx = out_layout
      .resolve_variant_index(&EdnTag::new("none"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "MapDestruct missing `:none`"))?;
    let some_idx = out_layout
      .resolve_variant_index(&EdnTag::new("some"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "MapDestruct missing `:some`"))?;

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    let ep = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(map_tmp));
    self.emit(Instruction::Call(FN_HAMT_FIRST_ENTRY));
    self.emit(Instruction::LocalTee(ep));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit_rc_drop(map_tmp);
      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(out_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(out_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::Else);
    {
      let k0 = self.alloc_local(k_vt);
      let v0 = self.alloc_local(v_vt);
      let h0 = self.alloc_local(ValType::I32);
      let km0 = self.alloc_local(ValType::I32);

      self.emit(Instruction::LocalGet(ep));
      self.emit_load_slot(0, k_vt);
      self.emit(Instruction::LocalSet(k0));
      if k_heap {
        self.emit_rc_dup(k0);
      }

      self.emit(Instruction::LocalGet(ep));
      self.emit_load_slot(8, v_vt);
      self.emit(Instruction::LocalSet(v0));
      if v_heap {
        self.emit_rc_dup(v0);
      }

      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(16)));
      self.emit(Instruction::LocalSet(h0));

      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(20)));
      self.emit(Instruction::I32Const(0xFF));
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalSet(km0));

      let tail_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit_push_slot_i64(k0, k_vt);
      self.emit(Instruction::LocalGet(h0));
      self.emit(Instruction::LocalGet(km0));
      self.emit(Instruction::Call(FN_HAMT_MAP_DISSOC));
      self.emit(Instruction::LocalSet(tail_ptr));

      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(out_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(out_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(k0));
      self.emit_store_slot(EnumLayout::payload_offset(0), k_vt);
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(v0));
      self.emit_store_slot(EnumLayout::payload_offset(1), v_vt);
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(tail_ptr));
      self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(2))));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }
}
