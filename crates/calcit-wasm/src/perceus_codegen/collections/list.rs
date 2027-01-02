//! Core `List` lowering helpers for [`FnCodegen`].

use super::*;

pub(in crate::perceus_codegen) fn is_pure_scalar_proc(proc: CalcitProc) -> bool {
  matches!(
    proc,
    CalcitProc::NativeAdd
      | CalcitProc::NativeMinus
      | CalcitProc::NativeMultiply
      | CalcitProc::NativeDivide
      | CalcitProc::Floor
      | CalcitProc::Ceil
      | CalcitProc::Round
      | CalcitProc::Sqrt
      | CalcitProc::Sin
      | CalcitProc::Cos
      | CalcitProc::NativeNumberRem
      | CalcitProc::NativeNumberFract
      | CalcitProc::NativeLessThan
      | CalcitProc::NativeGreaterThan
      | CalcitProc::Not
      | CalcitProc::BitAnd
      | CalcitProc::BitOr
      | CalcitProc::BitXor
      | CalcitProc::BitNot
      | CalcitProc::BitShl
      | CalcitProc::BitShr
      | CalcitProc::BitUshr
      | CalcitProc::BitImul
  )
}

/// Conservative check that evaluating `expr` cannot drop or consume `local`.
pub(in crate::perceus_codegen) fn expr_cannot_drop_local(expr: &PerceusExpr, local: &PerceusLocal) -> bool {
  match &expr.kind {
    PerceusExprKind::Literal(_) => true,
    PerceusExprKind::Local { sym, idx } => *idx != local.idx || sym != &local.sym,
    PerceusExprKind::Dup {
      local: dup_local, body, ..
    } => dup_local != local && expr_cannot_drop_local(body, local),
    PerceusExprKind::Drop {
      local: drop_local, body, ..
    }
    | PerceusExprKind::DropReuse {
      local: drop_local, body, ..
    } => drop_local != local && expr_cannot_drop_local(body, local),
    PerceusExprKind::CallProc { proc, args } => is_pure_scalar_proc(*proc) && args.iter().all(|a| expr_cannot_drop_local(a, local)),
    PerceusExprKind::If {
      cond,
      then_branch,
      else_branch,
    } => {
      expr_cannot_drop_local(cond, local) && expr_cannot_drop_local(then_branch, local) && expr_cannot_drop_local(else_branch, local)
    }
    PerceusExprKind::Let { init, body, .. } => {
      expr_cannot_drop_local(init, local) && body.iter().all(|e| expr_cannot_drop_local(e, local))
    }
    PerceusExprKind::Do(items) => items.iter().all(|e| expr_cannot_drop_local(e, local)),
    PerceusExprKind::StructConstruct { fields, .. } => fields.iter().all(|(_, v)| expr_cannot_drop_local(v, local)),
    PerceusExprKind::EnumConstruct { payloads, .. } => payloads.iter().all(|p| expr_cannot_drop_local(p, local)),
    PerceusExprKind::StructFieldGet { target, .. } => expr_cannot_drop_local(target, local),
    _ => false,
  }
}

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn is_pure_scalar_proc(proc: CalcitProc) -> bool {
    is_pure_scalar_proc(proc)
  }

  pub(in crate::perceus_codegen) fn expr_cannot_drop_local(expr: &PerceusExpr, local: &PerceusLocal) -> bool {
    expr_cannot_drop_local(expr, local)
  }

  /// Elides a redundant `FN_RC_DUP` + `FN_RC_DROP` pair when a read-only collection operation
  /// receives `Dup(local, Local(local))` and none of `other_exprs` can drop `local` before the
  /// collection read completes.
  pub(in crate::perceus_codegen) fn try_borrow_dup_local(&self, coll_expr: &PerceusExpr, other_exprs: &[&PerceusExpr]) -> Option<u32> {
    if coll_expr.borrowed {
      return None;
    }
    let PerceusExprKind::Dup { local, body, .. } = &coll_expr.kind else {
      return None;
    };
    if !matches!(
      &body.kind,
      PerceusExprKind::Local { sym, idx } if *idx == local.idx && sym == &local.sym
    ) {
      return None;
    }
    let (_, wasm_idx) = self.peel_local_wasm_idx(coll_expr)?;
    if self.local_wasm_type(wasm_idx) != ValType::I32 {
      return None;
    }
    if other_exprs.iter().all(|e| expr_cannot_drop_local(e, local)) {
      Some(wasm_idx)
    } else {
      None
    }
  }

  /// Evaluates `idx_expr` directly as a native `i64` integer index when statically proven safe
  /// or backed by an integer native local/type, avoiding `f64.trunc` and float conversions.
  pub(in crate::perceus_codegen) fn try_emit_native_int_index(
    &mut self,
    idx_expr: &PerceusExpr,
  ) -> Result<Option<u32>, PerceusCodegenError> {
    if self.expr_proven_safe_int_bound(idx_expr).is_some() {
      self.emit_proven_safe_i64_expr(idx_expr)?;
      let idx_i64 = self.alloc_local(ValType::I64);
      self.emit(Instruction::LocalSet(idx_i64));
      return Ok(Some(idx_i64));
    }
    if let Some(kind @ (NativeNumericKind::I32S | NativeNumericKind::I32U | NativeNumericKind::I64S | NativeNumericKind::I64U)) =
      self.expr_native_kind(idx_expr)
    {
      self.emit_native_numeric_expr(idx_expr, kind)?;
      match kind {
        NativeNumericKind::I32S => self.emit(Instruction::I64ExtendI32S),
        NativeNumericKind::I32U => self.emit(Instruction::I64ExtendI32U),
        NativeNumericKind::I64S | NativeNumericKind::I64U => {}
        _ => unreachable!(),
      }
      let idx_i64 = self.alloc_local(ValType::I64);
      self.emit(Instruction::LocalSet(idx_i64));
      return Ok(Some(idx_i64));
    }
    Ok(None)
  }
  pub(in crate::perceus_codegen) fn emit_list_literal(
    &mut self,
    list_ty: &CalcitTypeAnnotation,
    fallback_elem_ty: Option<&CalcitTypeAnnotation>,
    elements: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let target_elem_ty = extract_list_elem_type(list_ty);
    let target_is_nullable = target_elem_ty
      .as_ref()
      .is_some_and(|et| matches!(et.as_ref(), CalcitTypeAnnotation::Nullable(_)));
    let mut evaluated: Vec<(u32, ValType)> = Vec::with_capacity(elements.len());
    let mut any_elem_heap = target_is_nullable;
    for elem in elements {
      if target_is_nullable {
        let et = target_elem_ty.as_ref().expect("nullable elem");
        self.emit_expr_coerced(elem, et.as_ref())?;
        let tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(tmp));
        evaluated.push((tmp, ValType::I32));
      } else {
        let elem_eff = self.effective_type(elem);
        if effective_ownership(elem.ownership, elem_eff.as_ref()).is_heap_managed() {
          any_elem_heap = true;
        }
        let v_ty = wasm_val_type(elem_eff.as_ref());
        self.emit_expr(elem)?;
        let tmp = self.alloc_local(v_ty);
        self.emit(Instruction::LocalSet(tmp));
        evaluated.push((tmp, v_ty));
      }
    }

    let is_heap = if !elements.is_empty() {
      any_elem_heap
    } else {
      extract_list_elem_type(list_ty)
        .map(|et| classify_ownership(et.as_ref()).is_heap_managed())
        .or_else(|| fallback_elem_ty.map(classify_ownership).map(RcOwnershipClass::is_heap_managed))
        .unwrap_or(false)
    };
    let desc_id = if is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
    let len = elements.len() as i32;
    let total_bytes = (16 + len * 8).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);

    let ptr = emit_alloc_const_header(self, total_bytes, kind_and_size);

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(len));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(len));
    self.emit(Instruction::I32Store(mem_i32(12)));

    for (i, (tmp, v_ty)) in evaluated.into_iter().enumerate() {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(tmp));
      self.emit_store_slot(16 + (i as u64) * 8, v_ty);
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_count(&mut self, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    if let Some(xs_idx) = self.try_borrow_dup_local(xs_expr, &[]) {
      self.emit(Instruction::LocalGet(xs_idx));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::F64ConvertI32U);
      return Ok(());
    }
    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(len_tmp));

    if !xs_expr.borrowed {
      self.emit_rc_drop(xs_tmp);
    }

    self.emit(Instruction::LocalGet(len_tmp));
    self.emit(Instruction::F64ConvertI32U);
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_empty(&mut self, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    if let Some(xs_idx) = self.try_borrow_dup_local(xs_expr, &[]) {
      self.emit(Instruction::LocalGet(xs_idx));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32Eqz);
      return Ok(());
    }
    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Eqz);
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(res_tmp));

    if !xs_expr.borrowed {
      self.emit_rc_drop(xs_tmp);
    }

    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_push(
    &mut self,
    xs_expr: &PerceusExpr,
    elem_expr: &PerceusExpr,
    is_prepend: bool,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    let elem_eff = self.effective_type(elem_expr);
    let elem_val_ty = wasm_val_type(elem_eff.as_ref());
    self.emit_expr(elem_expr)?;
    let elem_tmp = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalSet(elem_tmp));

    let desc_id = if effective_ownership(elem_expr.ownership, elem_eff.as_ref()).is_heap_managed() {
      DESC_LIST_HEAP
    } else {
      DESC_LIST_SCALAR
    };

    if is_prepend {
      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::Call(FN_LIST_PREPARE_PREPEND));
      self.emit(Instruction::LocalTee(dst_tmp));
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit_store_slot(16, elem_val_ty);
      self.emit(Instruction::LocalGet(dst_tmp));
    } else {
      let old_len_tmp = self.emit_load_collection_len(xs_tmp);

      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
      self.emit(Instruction::LocalTee(dst_tmp));
      self.emit(Instruction::LocalGet(old_len_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit_store_slot(16, elem_val_ty);
      self.emit(Instruction::LocalGet(dst_tmp));
    }
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_nth_unchecked(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(expr_ty.clone()));
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed();

    let (xs_tmp, needs_coll_drop) = if let Some(borrowed_idx) = self.try_borrow_dup_local(xs_expr, &[idx_expr]) {
      (borrowed_idx, false)
    } else {
      self.emit_expr(xs_expr)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      (tmp, !xs_expr.borrowed)
    };

    let i_tmp = self.alloc_local(ValType::I32);
    if let Some(idx_i64) = self.try_emit_native_int_index(idx_expr)? {
      let len_tmp = self.emit_load_collection_len(xs_tmp);
      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64LtU);

      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Call(FN_LIST_BOUNDS_TRAP));
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::I32WrapI64);
      self.emit(Instruction::LocalSet(i_tmp));
    } else {
      self.emit_expr(idx_expr)?;
      let idx_tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(idx_tmp));

      let len_tmp = self.emit_load_collection_len(xs_tmp);

      // Validate `idx >= 0.0 && idx == trunc(idx) && idx < f64(len)`.
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Ge);

      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::I32And);

      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32And);

      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Call(FN_LIST_BOUNDS_TRAP));
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32TruncF64U);
      self.emit(Instruction::LocalSet(i_tmp));
    }

    let val_tmp = self.alloc_local(elem_val_ty);
    if self.is_packed_bool_expr(xs_expr) {
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
    } else {
      self.emit_slot_addr(xs_tmp, i_tmp, 3);
      self.emit_load_slot(16, elem_val_ty);
    }
    self.emit(Instruction::LocalSet(val_tmp));

    if elem_is_heap {
      self.emit_rc_dup(val_tmp);
    }
    if needs_coll_drop {
      self.emit_rc_drop(xs_tmp);
    }

    self.emit(Instruction::LocalGet(val_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_nth_optional(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fallback_opt;
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic));
      fallback_opt = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![elem_ty]));
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some` variant"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none` variant"))?;
    let (elem_val_ty, elem_own) = opt_layout.variants[some_idx]
      .payloads
      .first()
      .copied()
      .unwrap_or((ValType::I32, RcOwnershipClass::HeapManaged));

    let (xs_tmp, needs_coll_drop) = if let Some(borrowed_idx) = self.try_borrow_dup_local(xs_expr, &[idx_expr]) {
      (borrowed_idx, false)
    } else {
      self.emit_expr(xs_expr)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      (tmp, !xs_expr.borrowed)
    };

    let native_idx = self.try_emit_native_int_index(idx_expr)?;
    let idx_f64 = if native_idx.is_none() {
      self.emit_expr(idx_expr)?;
      let tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    } else {
      None
    };

    let len_tmp = self.emit_load_collection_len(xs_tmp);

    if let Some(idx_i64) = native_idx {
      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64LtU);
    } else {
      let idx_tmp = idx_f64.expect("f64 index local");
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Ge);

      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::I32And);

      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32And);
    }

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let val_tmp = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalGet(xs_tmp));
      if let Some(idx_i64) = native_idx {
        self.emit(Instruction::LocalGet(idx_i64));
        self.emit(Instruction::I32WrapI64);
      } else {
        self.emit(Instruction::LocalGet(idx_f64.expect("f64 index local")));
        self.emit(Instruction::I32TruncF64U);
      }
      if self.is_packed_bool_expr(xs_expr) {
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
      } else {
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
      }
      self.emit(Instruction::LocalSet(val_tmp));

      if elem_own.is_heap_managed() {
        self.emit_rc_dup(val_tmp);
      }
      if needs_coll_drop {
        self.emit_rc_drop(xs_tmp);
      }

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
      self.emit_store_slot(EnumLayout::payload_offset(0), elem_val_ty);

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      if needs_coll_drop {
        self.emit_rc_drop(xs_tmp);
      }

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

  pub(in crate::perceus_codegen) fn emit_list_edge_optional(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    is_last: bool,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fallback_opt;
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Dynamic));
      fallback_opt = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![elem_ty]));
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some` variant"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none` variant"))?;
    let (elem_val_ty, elem_own) = opt_layout.variants[some_idx]
      .payloads
      .first()
      .copied()
      .unwrap_or((ValType::I32, RcOwnershipClass::HeapManaged));

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(len_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GtU);

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let val_tmp = self.alloc_local(elem_val_ty);
      if is_last {
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
      } else {
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit_load_slot(16, elem_val_ty);
      }
      self.emit(Instruction::LocalSet(val_tmp));

      if elem_own.is_heap_managed() {
        self.emit_rc_dup(val_tmp);
      }
      self.emit_rc_drop(xs_tmp);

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
      self.emit_store_slot(EnumLayout::payload_offset(0), elem_val_ty);

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit_rc_drop(xs_tmp);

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

  /// Zero-allocation fused `List` indexed read with default value (`.get-or` / `.unwrap-or (.get xs i) def`).
  pub(in crate::perceus_codegen) fn emit_list_get_or(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
    default_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(expr_ty.clone()));
    let val_ty = wasm_val_type(expr_ty);
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    if elem_val_ty != val_ty {
      // Fallback to generic boxed path if element representation differs from result type.
      self.emit_expr(xs_expr)?;
      let xs_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(xs_tmp));
      self.emit_expr(idx_expr)?;
      self.emit(Instruction::Drop);
      if !xs_expr.borrowed {
        self.emit_rc_drop(xs_tmp);
      }
      return self.emit_expr_coerced(default_expr, expr_ty);
    }
    let val_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && val_ty == ValType::I32;
    let def_eff = self.effective_type(default_expr);
    let def_is_heap = effective_ownership(default_expr.ownership, def_eff.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    let (xs_tmp, needs_coll_drop) = if let Some(borrowed_idx) = self.try_borrow_dup_local(xs_expr, &[idx_expr, default_expr]) {
      (borrowed_idx, false)
    } else {
      self.emit_expr(xs_expr)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      (tmp, !xs_expr.borrowed)
    };

    let native_idx = self.try_emit_native_int_index(idx_expr)?;
    let idx_f64 = if native_idx.is_none() {
      self.emit_expr(idx_expr)?;
      let tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    } else {
      None
    };

    fn is_rc_neutral_pure_default(e: &PerceusExpr) -> bool {
      match &e.kind {
        PerceusExprKind::Literal(_) => true,
        PerceusExprKind::StructConstruct { fields, .. } => fields.iter().all(|(_, f)| is_rc_neutral_pure_default(f)),
        PerceusExprKind::EnumConstruct { payloads, .. } => payloads.iter().all(is_rc_neutral_pure_default),
        PerceusExprKind::ListLiteral { elements, .. } => elements.is_empty(),
        _ => false,
      }
    }

    let lazy_default = match &default_expr.kind {
      PerceusExprKind::Literal(_) => true,
      PerceusExprKind::Local { .. } => !def_is_heap,
      PerceusExprKind::Dup { local, body, .. } => {
        def_is_heap && matches!(&body.kind, PerceusExprKind::Local { sym, idx } if *idx == local.idx && sym == &local.sym)
      }
      _ => is_rc_neutral_pure_default(default_expr),
    };

    let eager_def_tmp = if lazy_default {
      None
    } else {
      self.emit_expr_coerced(default_expr, expr_ty)?;
      let tmp = self.alloc_local(val_ty);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    };

    let len_tmp = self.emit_load_collection_len(xs_tmp);

    if let Some(idx_i64) = native_idx {
      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64LtU);
    } else {
      let idx_tmp = idx_f64.expect("f64 index local");
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Ge);

      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::I32And);

      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32And);
    }

    self.emit(Instruction::If(BlockType::Result(val_ty)));
    self.block_depth += 1;
    {
      let val_tmp = self.alloc_local(val_ty);
      self.emit(Instruction::LocalGet(xs_tmp));
      if let Some(idx_i64) = native_idx {
        self.emit(Instruction::LocalGet(idx_i64));
        self.emit(Instruction::I32WrapI64);
      } else {
        self.emit(Instruction::LocalGet(idx_f64.expect("f64 index local")));
        self.emit(Instruction::I32TruncF64U);
      }
      if self.is_packed_bool_expr(xs_expr) {
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
      } else {
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, val_ty);
      }
      self.emit(Instruction::LocalSet(val_tmp));

      if val_is_heap {
        self.emit_rc_dup(val_tmp);
      }
      if needs_coll_drop {
        self.emit_drop_ptr_typed(xs_tmp, xs_eff.as_ref());
      }
      if let Some(def_tmp) = eager_def_tmp
        && def_is_heap
      {
        self.emit_drop_ptr_typed(def_tmp, def_eff.as_ref());
      }
      self.emit(Instruction::LocalGet(val_tmp));
    }
    self.emit(Instruction::Else);
    {
      if needs_coll_drop {
        self.emit_drop_ptr_typed(xs_tmp, xs_eff.as_ref());
      }
      if let Some(def_tmp) = eager_def_tmp {
        self.emit(Instruction::LocalGet(def_tmp));
      } else {
        self.emit_expr_coerced(default_expr, expr_ty)?;
      }
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  /// Zero-allocation fused `List` indexed read with unwrap (`.unwrap (.get xs i)`).
  pub(in crate::perceus_codegen) fn emit_list_get_unwrap(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(expr_ty.clone()));
    let val_ty = wasm_val_type(expr_ty);
    let val_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    let (xs_tmp, needs_coll_drop) = if let Some(borrowed_idx) = self.try_borrow_dup_local(xs_expr, &[idx_expr]) {
      (borrowed_idx, false)
    } else {
      self.emit_expr(xs_expr)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      (tmp, !xs_expr.borrowed)
    };

    let native_idx = self.try_emit_native_int_index(idx_expr)?;
    let idx_f64 = if native_idx.is_none() {
      self.emit_expr(idx_expr)?;
      let tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    } else {
      None
    };

    let len_tmp = self.emit_load_collection_len(xs_tmp);

    if let Some(idx_i64) = native_idx {
      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64LtU);
    } else {
      let idx_tmp = idx_f64.expect("f64 index local");
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Ge);

      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::I32And);

      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32And);
    }

    self.emit(Instruction::If(BlockType::Result(val_ty)));
    self.block_depth += 1;
    {
      let val_tmp = self.alloc_local(val_ty);
      self.emit(Instruction::LocalGet(xs_tmp));
      if let Some(idx_i64) = native_idx {
        self.emit(Instruction::LocalGet(idx_i64));
        self.emit(Instruction::I32WrapI64);
      } else {
        self.emit(Instruction::LocalGet(idx_f64.expect("f64 index local")));
        self.emit(Instruction::I32TruncF64U);
      }
      if self.is_packed_bool_expr(xs_expr) {
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
      } else {
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, val_ty);
      }
      self.emit(Instruction::LocalSet(val_tmp));

      if val_is_heap {
        self.emit_rc_dup(val_tmp);
      }
      if needs_coll_drop {
        self.emit_drop_ptr_typed(xs_tmp, xs_eff.as_ref());
      }
      self.emit(Instruction::LocalGet(val_tmp));
    }
    self.emit(Instruction::Else);
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  /// Zero-allocation, zero-RC borrowed `List<HeapT>` indexed read with live-local default.
  /// Caller guarantees `xs_wasm_idx` and `def_wasm_idx` remain live and unmodified until
  /// the borrowed result's last use, and elides `Drop` on the bound result.
  pub(in crate::perceus_codegen) fn emit_list_get_or_borrowed(
    &mut self,
    xs_wasm_idx: u32,
    idx_expr: &PerceusExpr,
    def_wasm_idx: u32,
  ) -> Result<(), PerceusCodegenError> {
    let native_idx = self.try_emit_native_int_index(idx_expr)?;
    let idx_f64 = if native_idx.is_none() {
      self.emit_expr(idx_expr)?;
      let tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    } else {
      None
    };

    let len_tmp = self.emit_load_collection_len(xs_wasm_idx);

    if let Some(idx_i64) = native_idx {
      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64LtU);
    } else {
      let idx_tmp = idx_f64.expect("f64 index local");
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Ge);

      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::I32And);

      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32And);
    }

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(xs_wasm_idx));
      if let Some(idx_i64) = native_idx {
        self.emit(Instruction::LocalGet(idx_i64));
        self.emit(Instruction::I32WrapI64);
      } else {
        self.emit(Instruction::LocalGet(idx_f64.expect("f64 index local")));
        self.emit(Instruction::I32TruncF64U);
      }
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, ValType::I32);
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(def_wasm_idx));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  /// Zero-allocation, zero-RC borrowed `List<HeapT>` indexed read with unwrap.
  /// Caller guarantees `xs_wasm_idx` remains live and unmodified until the borrowed
  /// result's last use, and elides `Drop` on the bound result.
  pub(in crate::perceus_codegen) fn emit_list_get_unwrap_borrowed(
    &mut self,
    xs_wasm_idx: u32,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let native_idx = self.try_emit_native_int_index(idx_expr)?;
    let idx_f64 = if native_idx.is_none() {
      self.emit_expr(idx_expr)?;
      let tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    } else {
      None
    };

    let len_tmp = self.emit_load_collection_len(xs_wasm_idx);

    if let Some(idx_i64) = native_idx {
      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64LtU);
    } else {
      let idx_tmp = idx_f64.expect("f64 index local");
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Ge);

      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::I32And);

      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32And);
    }

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(xs_wasm_idx));
      if let Some(idx_i64) = native_idx {
        self.emit(Instruction::LocalGet(idx_i64));
        self.emit(Instruction::I32WrapI64);
      } else {
        self.emit(Instruction::LocalGet(idx_f64.expect("f64 index local")));
        self.emit(Instruction::I32TruncF64U);
      }
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, ValType::I32);
    }
    self.emit(Instruction::Else);
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_rest(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_is_heap = extract_list_elem_type(xs_eff.as_ref())
      .or_else(|| extract_list_elem_type(expr_ty))
      .is_some_and(|et| classify_ownership(et.as_ref()).is_heap_managed());
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(len_tmp));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32GtU);

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let new_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(new_len));

      let total_bytes = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(new_len));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(total_bytes));

      let dst_tmp = self.emit_alloc_with_header(total_bytes, desc_id);

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(new_len));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(new_len));
      self.emit(Instruction::I32Store(mem_i32(12)));

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Const(24));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(new_len));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

      if elem_is_heap {
        // When xs is uniquely owned, drop element 0 and free xs directly;
        // when shared, dup remaining elements and decrement xs.
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::I32Load(mem_i32(0)));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::Call(FN_FREE));
        }
        self.emit(Instruction::Else);
        {
          let i_tmp = self.alloc_local(ValType::I32);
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

            self.emit_slot_addr(xs_tmp, i_tmp, 3);
            self.emit(Instruction::I32Load(mem_i32(16)));
            self.emit(Instruction::Call(FN_RC_DUP));

            self.emit_inc_i32(i_tmp);
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit_rc_drop(xs_tmp);
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      } else {
        self.emit_rc_drop(xs_tmp);
      }

      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::Else);
    {
      self.emit_rc_drop(xs_tmp);
      self.emit_list_literal(expr_ty, None, &[])?;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_assoc(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
    val_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let val_eff = self.effective_type(val_expr);
    let raw_elem = extract_list_elem_type(xs_eff.as_ref())
      .or_else(|| extract_list_elem_type(expr_ty))
      .unwrap_or_else(|| val_eff.clone());
    let elem_ty = merge_type_evidence(&raw_elem, &val_eff);
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    let flat_struct_val = match &val_expr.kind {
      PerceusExprKind::StructConstruct { struct_def, fields } => Some((None, struct_def.as_ref(), fields.as_slice())),
      PerceusExprKind::ReuseAlloc {
        token,
        kind: calcit_core::perceus_rc::ReuseAllocKind::StructConstruct { struct_def, fields },
        ..
      } => Some((Some(*token), struct_def.as_ref(), fields.as_slice())),
      _ => None,
    };
    if elem_is_heap
      && let Some((reuse_token, struct_def, fields)) = flat_struct_val
      && let Ok(s_layout) = self.resolve_struct_layout(struct_def, val_eff.as_ref(), None)
      && !s_layout.has_heap_fields()
      && fields.len() == s_layout.fields.len()
      && let Ok(elem_layout) = self.resolve_struct_layout(None, elem_ty.as_ref(), None)
      && elem_layout.struct_def_id == s_layout.struct_def_id
    {
      return self.emit_list_assoc_flat_struct_in_place(xs_expr, &xs_eff, idx_expr, fields, s_layout, reuse_token);
    }

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    let native_idx = self.try_emit_native_int_index(idx_expr)?;
    let idx_f64 = if native_idx.is_none() {
      self.emit_expr(idx_expr)?;
      let tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    } else {
      None
    };

    self.emit_expr(val_expr)?;
    let val_tmp = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalSet(val_tmp));

    let len_tmp = self.emit_load_collection_len(xs_tmp);

    let idx_tmp = if let Some(idx_i64) = native_idx {
      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64LtU);
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Call(FN_LIST_BOUNDS_TRAP));
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::I32WrapI64);
      self.emit(Instruction::LocalSet(tmp));
      tmp
    } else {
      self.emit_checked_list_index(idx_f64.expect("f64 index local"), len_tmp)
    };

    let packed_bool = self.is_packed_bool_expr(xs_expr);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(0)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      if packed_bool {
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(idx_tmp));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit(Instruction::I32Store8(mem_u8(12)));
      } else {
        if elem_is_heap {
          let old_elem = self.alloc_local(ValType::I32);
          self.emit_slot_addr(xs_tmp, idx_tmp, 3);
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::LocalSet(old_elem));
          self.emit_drop_ptr_typed(old_elem, elem_ty.as_ref());
        }
        self.emit_slot_addr(xs_tmp, idx_tmp, 3);
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit_store_slot(16, elem_val_ty);
      }

      self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));

      self.emit(Instruction::LocalGet(xs_tmp));
    }
    self.emit(Instruction::Else);
    {
      if packed_bool {
        let dst = self.emit_alloc_bytes_of_len(len_tmp, DESC_BUFFER);
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(idx_tmp));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit(Instruction::I32Store8(mem_u8(12)));

        self.emit_drop_ptr_typed(xs_tmp, xs_eff.as_ref());
        self.emit(Instruction::LocalGet(dst));
      } else {
        let dst = self.emit_alloc_list_of_len(len_tmp, desc_id);
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::I32Const(16));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::I32Const(16));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

        if elem_is_heap {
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
            self.emit(Instruction::LocalGet(idx_tmp));
            self.emit(Instruction::I32Ne);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit_slot_addr(xs_tmp, i_tmp, 3);
            self.emit(Instruction::I32Load(mem_i32(16)));
            self.emit(Instruction::Call(FN_RC_DUP));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit_inc_i32(i_tmp);
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;
        }

        self.emit_slot_addr(dst, idx_tmp, 3);
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit_store_slot(16, elem_val_ty);

        self.emit_drop_ptr_typed(xs_tmp, xs_eff.as_ref());
        self.emit(Instruction::LocalGet(dst));
      }
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  /// Zero-allocation in-place slot struct overwrite for `(.assoc xs idx (FlatStruct ...))`:
  /// when `xs.rc == 1` AND `xs[idx].rc == 1`, overwrites scalar fields directly in `xs[idx]`
  /// without allocating a new struct or freeing the old one. Falls back cleanly when either
  /// the list or the element struct is shared (`rc > 1`, e.g. `[b0, b0]`).
  fn emit_list_assoc_flat_struct_in_place(
    &mut self,
    xs_expr: &PerceusExpr,
    xs_eff: &CalcitTypeAnnotation,
    idx_expr: &PerceusExpr,
    fields: &[(EdnTag, PerceusExpr)],
    s_layout: &StructLayout,
    reuse_token: Option<calcit_core::perceus_rc::ReuseToken>,
  ) -> Result<(), PerceusCodegenError> {
    let reuse_ptr_local = reuse_token.and_then(|tok| self.reuse_slots.get(&tok).map(|s| s.reuse_ptr_local));
    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    let native_idx = self.try_emit_native_int_index(idx_expr)?;
    let idx_f64 = if native_idx.is_none() {
      self.emit_expr(idx_expr)?;
      let tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    } else {
      None
    };

    let mut evaluated: Vec<(usize, u32, ValType)> = Vec::with_capacity(fields.len());
    for (tag, val_expr) in fields {
      let field_idx = s_layout
        .resolve_field_index(tag, None)
        .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("unknown struct field `:{tag}` in flat list assoc")))?;
      let f_ty = s_layout.fields[field_idx].val_type;
      self.emit_expr(val_expr)?;
      let tmp = self.alloc_local(f_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated.push((field_idx, tmp, f_ty));
    }

    if let Some(r_ptr) = reuse_ptr_local {
      self.emit(Instruction::LocalGet(r_ptr));
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(r_ptr));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    let len_tmp = self.emit_load_collection_len(xs_tmp);
    let idx_tmp = if let Some(idx_i64) = native_idx {
      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64LtU);
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Call(FN_LIST_BOUNDS_TRAP));
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(idx_i64));
      self.emit(Instruction::I32WrapI64);
      self.emit(Instruction::LocalSet(tmp));
      tmp
    } else {
      self.emit_checked_list_index(idx_f64.expect("f64 index local"), len_tmp)
    };

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(0)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let old_elem = self.alloc_local(ValType::I32);
      self.emit_slot_addr(xs_tmp, idx_tmp, 3);
      self.emit(Instruction::I32Load(mem_i32(16)));
      self.emit(Instruction::LocalTee(old_elem));
      self.emit(Instruction::I32Load(mem_i32(0)));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        // Both list and element struct are uniquely owned: overwrite fields in place!
        for &(field_idx, f_tmp, f_ty) in &evaluated {
          self.emit(Instruction::LocalGet(old_elem));
          self.emit(Instruction::LocalGet(f_tmp));
          self.emit_store_slot(s_layout.field_offset(field_idx), f_ty);
        }
      }
      self.emit(Instruction::Else);
      {
        // Element struct is shared (`rc > 1`): decrement old rc, allocate fresh struct, store in slot.
        self.emit(Instruction::LocalGet(old_elem));
        self.emit(Instruction::LocalGet(old_elem));
        self.emit(Instruction::I32Load(mem_i32(0)));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Store(mem_i32(0)));

        let new_ptr = emit_alloc_const_header(self, s_layout.total_bytes, s_layout.kind_and_size);
        for &(field_idx, f_tmp, f_ty) in &evaluated {
          self.emit(Instruction::LocalGet(new_ptr));
          self.emit(Instruction::LocalGet(f_tmp));
          self.emit_store_slot(s_layout.field_offset(field_idx), f_ty);
        }
        self.emit_slot_addr(xs_tmp, idx_tmp, 3);
        self.emit(Instruction::LocalGet(new_ptr));
        self.emit_store_slot(16, ValType::I32);
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));

      self.emit(Instruction::LocalGet(xs_tmp));
    }
    self.emit(Instruction::Else);
    {
      let new_ptr = emit_alloc_const_header(self, s_layout.total_bytes, s_layout.kind_and_size);
      for &(field_idx, f_tmp, f_ty) in &evaluated {
        self.emit(Instruction::LocalGet(new_ptr));
        self.emit(Instruction::LocalGet(f_tmp));
        self.emit_store_slot(s_layout.field_offset(field_idx), f_ty);
      }

      let dst = self.emit_alloc_list_of_len(len_tmp, DESC_LIST_HEAP);
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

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
        self.emit(Instruction::LocalGet(idx_tmp));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit_slot_addr(xs_tmp, i_tmp, 3);
        self.emit(Instruction::I32Load(mem_i32(16)));
        self.emit(Instruction::Call(FN_RC_DUP));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit_slot_addr(dst, idx_tmp, 3);
      self.emit(Instruction::LocalGet(new_ptr));
      self.emit_store_slot(16, ValType::I32);

      self.emit_drop_ptr_typed(xs_tmp, xs_eff);
      self.emit(Instruction::LocalGet(dst));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_dissoc(
    &mut self,
    xs_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(idx_f64));

    let len_tmp = self.emit_load_collection_len(xs_tmp);

    let idx_tmp = self.emit_checked_list_index(idx_f64, len_tmp);

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::I32Const(desc_id));
    self.emit(Instruction::Call(FN_SET_REMOVE_AT));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_slice(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 || args.len() > 3 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`&list:slice` expects 2 or 3 arguments, got {}", args.len()),
      ));
    }
    let xs_eff = self.effective_type(&args[0]);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(&args[0])?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    let len_tmp = self.emit_load_collection_len(xs_tmp);

    let from_f64 = self.alloc_local(ValType::F64);
    self.emit_expr(&args[1])?;
    self.emit(Instruction::LocalSet(from_f64));

    let to_f64 = self.alloc_local(ValType::F64);
    if args.len() == 3 {
      let arg2_eff = self.effective_type(&args[2]);
      if wasm_val_type(arg2_eff.as_ref()) == ValType::I32 {
        let opt_layout = self.resolve_enum_layout(None, arg2_eff.as_ref(), None)?;
        let some_idx = opt_layout
          .resolve_variant_index(&EdnTag::new("some"), Some(0))
          .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some`"))?;
        self.emit_expr(&args[2])?;
        let opt_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(opt_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Const(some_idx as i32));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Result(ValType::F64)));
        self.block_depth += 1;
        {
          let v = self.alloc_local(ValType::F64);
          self.emit(Instruction::LocalGet(opt_ptr));
          self.emit(Instruction::F64Load(mem_f64(EnumLayout::payload_offset(0))));
          self.emit(Instruction::LocalSet(v));
          self.emit_rc_drop(opt_ptr);
          self.emit(Instruction::LocalGet(v));
        }
        self.emit(Instruction::Else);
        {
          self.emit_rc_drop(opt_ptr);
          self.emit(Instruction::LocalGet(len_tmp));
          self.emit(Instruction::F64ConvertI32U);
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::LocalSet(to_f64));
      } else {
        self.emit_expr(&args[2])?;
        self.emit(Instruction::LocalSet(to_f64));
      }
    } else {
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::LocalSet(to_f64));
    }

    // Strict slice bounds (#1849): both bounds must be finite integers with `0 <= from <= to <= len`.
    let len_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalGet(len_tmp));
    self.emit(Instruction::F64ConvertI32U);
    self.emit(Instruction::LocalSet(len_f64));

    // !(from == trunc(from) && to == trunc(to) && from >= 0 && to >= from && to <= len) -> Unreachable
    self.emit(Instruction::LocalGet(from_f64));
    self.emit(Instruction::LocalGet(from_f64));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);

    self.emit(Instruction::LocalGet(to_f64));
    self.emit(Instruction::LocalGet(to_f64));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(from_f64));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(to_f64));
    self.emit(Instruction::LocalGet(from_f64));
    self.emit(Instruction::F64Ge);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(to_f64));
    self.emit(Instruction::LocalGet(len_f64));
    self.emit(Instruction::F64Le);
    self.emit(Instruction::I32And);

    self.emit(Instruction::I32Eqz);
    self.emit_trap_if();

    let mut_from = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(from_f64));
    self.emit(Instruction::I32TruncF64U);
    self.emit(Instruction::LocalSet(mut_from));

    let mut_to = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(to_f64));
    self.emit(Instruction::I32TruncF64U);
    self.emit(Instruction::LocalSet(mut_to));

    let out_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(mut_to));
    self.emit(Instruction::LocalGet(mut_from));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::LocalSet(out_len));

    let dst = self.emit_alloc_list_of_len(out_len, desc_id);
    self.emit(Instruction::LocalGet(out_len));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(mut_from));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(out_len));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

      if elem_is_heap {
        let i_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::LocalGet(out_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));

          self.emit_slot_addr(dst, i_tmp, 3);
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::Call(FN_RC_DUP));

          self.emit_inc_i32(i_tmp);
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
      }
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit_rc_drop(xs_tmp);
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_concat(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    if args.is_empty() {
      return self.emit_list_literal(expr_ty, None, &[]);
    }
    let mut elem_acc = extract_list_elem_type(expr_ty).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let mut list_tmps = Vec::with_capacity(args.len());
    for arg in args {
      let eff = self.effective_type(arg);
      if let Some(et) = extract_list_elem_type(eff.as_ref()) {
        elem_acc = merge_type_evidence(&elem_acc, &et);
      }
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      list_tmps.push(tmp);
    }
    let elem_is_heap = classify_ownership(elem_acc.as_ref()).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    let total_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(total_len));
    for &lt in &list_tmps {
      self.emit(Instruction::LocalGet(total_len));
      self.emit(Instruction::LocalGet(lt));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(total_len));
    }

    let dst = self.emit_alloc_list_of_len(total_len, desc_id);
    let write_off = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(write_off));

    for lt in list_tmps {
      let sub_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(lt));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalTee(sub_len));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::I32Const(16));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(write_off));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(lt));
        self.emit(Instruction::I32Const(16));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(sub_len));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

        if elem_is_heap {
          let i_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::LocalGet(sub_len));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            self.emit_slot_addr(lt, i_tmp, 3);
            self.emit(Instruction::I32Load(mem_i32(16)));
            self.emit(Instruction::Call(FN_RC_DUP));

            self.emit_inc_i32(i_tmp);
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;
        }

        self.emit(Instruction::LocalGet(write_off));
        self.emit(Instruction::LocalGet(sub_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(write_off));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit_rc_drop(lt);
    }

    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_reverse(&mut self, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    let len_tmp = self.emit_load_collection_len(xs_tmp);

    // When `xs.rc == 1`, reverse uniform 8-byte slots in place with a two-pointer swap.
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(0)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        let lo = self.alloc_local(ValType::I32);
        let hi = self.alloc_local(ValType::I32);
        let lo_addr = self.alloc_local(ValType::I32);
        let hi_addr = self.alloc_local(ValType::I32);
        let lo_val = self.alloc_local(elem_val_ty);
        let hi_val = self.alloc_local(elem_val_ty);

        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(lo));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(hi));

        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(lo));
          self.emit(Instruction::LocalGet(hi));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));

          self.emit_slot_addr(xs_tmp, lo, 3);
          self.emit(Instruction::LocalTee(lo_addr));
          self.emit_load_slot(16, elem_val_ty);
          self.emit(Instruction::LocalSet(lo_val));

          self.emit_slot_addr(xs_tmp, hi, 3);
          self.emit(Instruction::LocalTee(hi_addr));
          self.emit_load_slot(16, elem_val_ty);
          self.emit(Instruction::LocalSet(hi_val));

          self.emit(Instruction::LocalGet(lo_addr));
          self.emit(Instruction::LocalGet(hi_val));
          self.emit_store_slot(16, elem_val_ty);

          self.emit(Instruction::LocalGet(hi_addr));
          self.emit(Instruction::LocalGet(lo_val));
          self.emit_store_slot(16, elem_val_ty);

          self.emit_inc_i32(lo);

          self.emit(Instruction::LocalGet(hi));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(hi));

          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));

      self.emit(Instruction::LocalGet(xs_tmp));
    }
    self.emit(Instruction::Else);
    {
      let dst = self.emit_alloc_list_of_len(len_tmp, desc_id);
      let i_tmp = self.alloc_local(ValType::I32);
      let val_tmp = self.alloc_local(elem_val_ty);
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

        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(val_tmp));

        if elem_is_heap {
          self.emit_rc_dup(val_tmp);
        }

        self.emit_slot_addr(dst, i_tmp, 3);
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit_store_slot(16, elem_val_ty);

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit_drop_ptr_typed(xs_tmp, xs_eff.as_ref());
      self.emit(Instruction::LocalGet(dst));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_contains_index(
    &mut self,
    xs_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_list_count(xs_expr)?;
    let len_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(len_f64));

    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalTee(idx_f64));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);

    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::LocalGet(len_f64));
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32And);
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_includes(
    &mut self,
    xs_expr: &PerceusExpr,
    elem_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_eff = self.effective_type(elem_expr);
    let raw_elem = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let merged_elem = merge_type_evidence(&raw_elem, &elem_eff);
    let elem_val_ty = wasm_val_type(merged_elem.as_ref());
    let elem_is_heap = effective_ownership(elem_expr.ownership, merged_elem.as_ref()).is_heap_managed();

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(elem_expr)?;
    let elem_tmp = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalSet(elem_tmp));

    self.emit_set_find_index_with_depth(xs_tmp, elem_tmp, merged_elem.as_ref(), 0)?;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(res_tmp));

    if elem_is_heap {
      self.emit_rc_drop(elem_tmp);
    }
    self.emit_rc_drop(xs_tmp);
    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_butlast(&mut self, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(len_tmp));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit_rc_drop(xs_tmp);
      let zero = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(zero));
      let empty = self.emit_alloc_list_of_len(zero, desc_id);
      self.emit(Instruction::LocalGet(empty));
    }
    self.emit(Instruction::Else);
    {
      let new_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(new_len));
      let dst = self.emit_alloc_list_of_len(new_len, desc_id);
      let i_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(new_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        let v = self.alloc_local(elem_val_ty);
        self.emit_slot_addr(xs_tmp, i_tmp, 3);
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

      self.emit_drop_ptr_typed(xs_tmp, xs_eff.as_ref());
      self.emit(Instruction::LocalGet(dst));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_assoc_neighbor(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
    val_expr: &PerceusExpr,
    is_after: bool,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let val_eff = self.effective_type(val_expr);
    let raw_elem = extract_list_elem_type(xs_eff.as_ref())
      .or_else(|| extract_list_elem_type(expr_ty))
      .unwrap_or_else(|| val_eff.clone());
    let elem_ty = merge_type_evidence(&raw_elem, &val_eff);
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));
    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(idx_f64));
    self.emit_expr(val_expr)?;
    let val_tmp = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalSet(val_tmp));

    let len_tmp = self.emit_load_collection_len(xs_tmp);

    let idx_tmp = self.emit_checked_list_index(idx_f64, len_tmp);
    let ins_pos = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(idx_tmp));
    if is_after {
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
    }
    self.emit(Instruction::LocalSet(ins_pos));

    let new_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(len_tmp));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalSet(new_len));
    let dst = self.emit_alloc_list_of_len(new_len, desc_id);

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
      self.emit_slot_addr(xs_tmp, i_tmp, 3);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(v));
      if elem_is_heap {
        self.emit_rc_dup(v);
      }

      let dst_idx = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(ins_pos));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(dst_idx));

      self.emit_slot_addr(dst, dst_idx, 3);
      self.emit(Instruction::LocalGet(v));
      self.emit_store_slot(16, elem_val_ty);

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_slot_addr(dst, ins_pos, 3);
    self.emit(Instruction::LocalGet(val_tmp));
    self.emit_store_slot(16, elem_val_ty);

    self.emit_rc_drop(xs_tmp);
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_destruct_list(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
    let list_desc = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    let out_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let none_idx = out_layout
      .resolve_variant_index(&EdnTag::new("none"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "ListDestruct missing `:none`"))?;
    let some_idx = out_layout
      .resolve_variant_index(&EdnTag::new("some"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "ListDestruct missing `:some`"))?;

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(len_tmp));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit_rc_drop(xs_tmp);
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
      let head = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(head));
      if elem_is_heap {
        self.emit_rc_dup(head);
      }

      let tail_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(tail_len));
      let tail_ptr = self.emit_alloc_list_of_len(tail_len, list_desc);

      let i_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(tail_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        let v = self.alloc_local(elem_val_ty);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(v));
        if elem_is_heap {
          self.emit_rc_dup(v);
        }
        self.emit_slot_addr(tail_ptr, i_tmp, 3);
        self.emit(Instruction::LocalGet(v));
        self.emit_store_slot(16, elem_val_ty);

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit_rc_drop(xs_tmp);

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
      self.emit(Instruction::LocalGet(head));
      self.emit_store_slot(EnumLayout::payload_offset(0), elem_val_ty);
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(tail_ptr));
      self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(1))));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }
}
