//! `List`, `Map`, `Set`, `String`, `Buffer`, and `BufList` lowering helpers for [`FnCodegen`].

use super::*;

#[derive(Clone, Copy)]
pub(super) enum SetBinOp {
  Union,
  Difference,
  Intersection,
}

impl<'a> FnCodegen<'a> {
  pub(super) fn emit_list_literal(
    &mut self,
    list_ty: &CalcitTypeAnnotation,
    fallback_elem_ty: Option<&CalcitTypeAnnotation>,
    elements: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let target_elem_ty = extract_list_elem_type(list_ty);
    let target_is_nullable = target_elem_ty
      .as_ref()
      .is_some_and(|et| matches!(et.as_ref(), CalcitTypeAnnotation::Nullable(_, _)));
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

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));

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

  pub(super) fn emit_list_count(&mut self, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(len_tmp));

    if !xs_expr.borrowed {
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }

    self.emit(Instruction::LocalGet(len_tmp));
    self.emit(Instruction::F64ConvertI32U);
    Ok(())
  }

  pub(super) fn emit_list_empty(&mut self, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Eqz);
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(res_tmp));

    if !xs_expr.borrowed {
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }

    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  pub(super) fn emit_list_push(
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
      let old_len_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(old_len_tmp));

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

  pub(super) fn emit_list_nth_unchecked(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(expr_ty.clone()));
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed();

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(idx_expr)?;
    let idx_tmp = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(idx_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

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

    let i_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::I32TruncF64U);
    self.emit(Instruction::LocalSet(i_tmp));

    let val_tmp = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::LocalGet(i_tmp));
    self.emit(Instruction::I32Const(3));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Add);
    self.emit_load_slot(16, elem_val_ty);
    self.emit(Instruction::LocalSet(val_tmp));

    if elem_is_heap {
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
    }
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));

    self.emit(Instruction::LocalGet(val_tmp));
    Ok(())
  }

  pub(super) fn emit_list_nth_optional(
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

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(idx_expr)?;
    let idx_tmp = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(idx_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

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

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let val_tmp = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32TruncF64U);
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(val_tmp));

      if elem_own.is_heap_managed() {
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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

  pub(super) fn emit_list_edge_optional(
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
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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

  pub(super) fn emit_list_rest(&mut self, expr_ty: &CalcitTypeAnnotation, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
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
      self.emit(Instruction::LocalTee(total_bytes));

      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(dst_tmp));

      // (select(total_bytes, LARGE_BLOCK_SIZE_TAG, total_bytes <u FREE_LIST_MAX_BYTES) << 16) | desc_id
      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::Select);
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(desc_id & 0xFFFF));
      self.emit(Instruction::I32Or);
      self.emit(Instruction::I32Store(mem_i32(4)));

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

            self.emit(Instruction::LocalGet(xs_tmp));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Load(mem_i32(16)));
            self.emit(Instruction::Call(FN_RC_DUP));

            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(i_tmp));
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      } else {
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }

      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit_list_literal(expr_ty, None, &[])?;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_list_map(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();

    let raw_in_elem = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let in_elem_ty = if let Some(sig) = &fn_sig
      && let Some(p0) = sig.arg_types.first()
    {
      merge_type_evidence(&raw_in_elem, p0)
    } else {
      raw_in_elem
    };
    let in_val_ty = wasm_val_type(in_elem_ty.as_ref());
    let in_is_heap = classify_ownership(in_elem_ty.as_ref()).is_heap_managed();

    let raw_out_elem = extract_list_elem_type(expr_ty).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let out_elem_ty = if let Some(sig) = &fn_sig {
      merge_type_evidence(&raw_out_elem, &sig.return_type)
    } else {
      raw_out_elem
    };
    let out_val_ty = wasm_val_type(out_elem_ty.as_ref());
    let out_is_heap = classify_ownership(out_elem_ty.as_ref()).is_heap_managed();
    let out_desc_id = if out_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let sig_idx = self.intern_sig(vec![ValType::I32, in_val_ty], vec![out_val_ty]);

    // When `xs.rc == 1`, map uniform 8-byte slots in place and update descriptor kind.
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(0)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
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

        let elem_tmp = self.alloc_local(in_val_ty);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, in_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        // Transfer xs[i]'s 1 owned reference directly into `fn_tmp(elem_tmp)` without $rc_dup,
        // enabling in-place reuse inside `fn_tmp` when the element itself has rc == 1.
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));

        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
        let mapped_tmp = self.alloc_local(out_val_ty);
        self.emit(Instruction::LocalSet(mapped_tmp));

        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(mapped_tmp));
        self.emit_store_slot(16, out_val_ty);

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      // Update descriptor kind (`DESC_LIST_SCALAR` <-> `DESC_LIST_HEAP`) while preserving size_tag.
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Load(mem_i32(4)));
      self.emit(Instruction::I32Const(-65536));
      self.emit(Instruction::I32And);
      self.emit(Instruction::I32Const(out_desc_id & 0xFFFF));
      self.emit(Instruction::I32Or);
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

      self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));

      self.emit(Instruction::LocalGet(xs_tmp));
    }
    self.emit(Instruction::Else);
    {
      let total_bytes = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalTee(total_bytes));

      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(dst_tmp));

      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::Select);
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(out_desc_id & 0xFFFF));
      self.emit(Instruction::I32Or);
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Store(mem_i32(12)));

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

        let elem_tmp = self.alloc_local(in_val_ty);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, in_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        if in_is_heap {
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));

        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
        let mapped_tmp = self.alloc_local(out_val_ty);
        self.emit(Instruction::LocalSet(mapped_tmp));

        self.emit(Instruction::LocalGet(dst_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(mapped_tmp));
        self.emit_store_slot(16, out_val_ty);

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_list_filter(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();

    let is_set = extract_set_elem_type(xs_eff.as_ref()).is_some()
      || (extract_list_elem_type(xs_eff.as_ref()).is_none() && extract_set_elem_type(expr_ty).is_some());
    let raw_elem = extract_list_elem_type(xs_eff.as_ref())
      .or_else(|| extract_set_elem_type(xs_eff.as_ref()))
      .or_else(|| extract_list_elem_type(expr_ty))
      .or_else(|| extract_set_elem_type(expr_ty))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_ty = if let Some(sig) = &fn_sig
      && let Some(p0) = sig.arg_types.first()
    {
      merge_type_evidence(&raw_elem, p0)
    } else {
      raw_elem
    };
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed();
    let desc_id = if is_set {
      if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR }
    } else if elem_is_heap {
      DESC_LIST_HEAP
    } else {
      DESC_LIST_SCALAR
    };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let sig_idx = self.intern_sig(vec![ValType::I32, elem_val_ty], vec![ValType::I32]);

    // When `xs.rc == 1`, compact kept elements in place using a write cursor and `$rc_drop` rejected heap items.
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(0)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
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

        let elem_tmp = self.alloc_local(elem_val_ty);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        if elem_is_heap {
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));

        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });

        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::LocalGet(out_len));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit_store_slot(16, elem_val_ty);

          self.emit(Instruction::LocalGet(out_len));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(out_len));
        }
        self.emit(Instruction::Else);
        {
          if elem_is_heap {
            self.emit(Instruction::LocalGet(elem_tmp));
            self.emit(Instruction::Call(FN_RC_DROP));
          }
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(out_len));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

      self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));

      self.emit(Instruction::LocalGet(xs_tmp));
    }
    self.emit(Instruction::Else);
    {
      let total_bytes = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalTee(total_bytes));

      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(dst_tmp));

      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::Select);
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(desc_id & 0xFFFF));
      self.emit(Instruction::I32Or);
      self.emit(Instruction::I32Store(mem_i32(4)));

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Store(mem_i32(12)));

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

        let elem_tmp = self.alloc_local(elem_val_ty);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        if elem_is_heap {
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));

        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });

        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          if elem_is_heap {
            self.emit(Instruction::LocalGet(elem_tmp));
            self.emit(Instruction::Call(FN_RC_DUP));
          }
          self.emit(Instruction::LocalGet(dst_tmp));
          self.emit(Instruction::LocalGet(out_len));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit_store_slot(16, elem_val_ty);

          self.emit(Instruction::LocalGet(out_len));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(out_len));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(out_len));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_map_filter(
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

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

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
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(entry));

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(16, k_vt);
      self.emit(Instruction::LocalSet(k_tmp));
      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(24, v_vt);
      self.emit(Instruction::LocalSet(v_tmp));

      if k_heap {
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      if v_heap {
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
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

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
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
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        if v_heap {
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        let dst_entry = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(dst_tmp));
        self.emit(Instruction::LocalGet(out_len));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(dst_entry));

        self.emit(Instruction::LocalGet(dst_entry));
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit_store_slot(16, k_vt);
        self.emit(Instruction::LocalGet(dst_entry));
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit_store_slot(24, v_vt);

        self.emit(Instruction::LocalGet(out_len));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(out_len));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(dst_tmp));
    self.emit(Instruction::LocalGet(out_len));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst_tmp));
    Ok(())
  }

  pub(super) fn emit_list_foldl(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    init_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    if extract_map_kv_types(xs_eff.as_ref()).is_some() {
      return self.emit_map_foldl(expr_ty, xs_expr, init_expr, fn_expr);
    }
    let init_eff = self.effective_type(init_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();

    let raw_elem = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_ty = if let Some(sig) = &fn_sig
      && let Some(p1) = sig.arg_types.get(1)
    {
      merge_type_evidence(&raw_elem, p1)
    } else {
      raw_elem
    };
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed();

    let mut acc_ty = merge_type_evidence(&Arc::new(expr_ty.clone()), &init_eff);
    if let Some(sig) = &fn_sig {
      acc_ty = merge_type_evidence(&acc_ty, &sig.return_type);
      if let Some(p0) = sig.arg_types.first() {
        acc_ty = merge_type_evidence(&acc_ty, p0);
      }
    }
    let acc_val_ty = wasm_val_type(acc_ty.as_ref());

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(init_expr)?;
    let acc_tmp = self.alloc_local(acc_val_ty);
    self.emit(Instruction::LocalSet(acc_tmp));

    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let sig_idx = self.intern_sig(vec![ValType::I32, acc_val_ty, elem_val_ty], vec![acc_val_ty]);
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

      let elem_tmp = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(elem_tmp));

      if elem_is_heap {
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(acc_tmp));
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      self.emit(Instruction::LocalSet(acc_tmp));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(acc_tmp));
    Ok(())
  }

  pub(super) fn emit_set_find_index_with_depth(
    &mut self,
    set_local: u32,
    needle_local: u32,
    elem_ty: &CalcitTypeAnnotation,
    depth: usize,
  ) -> Result<(), PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(set_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let i_tmp = self.alloc_local(ValType::I32);
    let found_idx = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::I32Const(-1));
    self.emit(Instruction::LocalSet(found_idx));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let cur_elem = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalGet(set_local));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(cur_elem));

      self.emit_borrowed_equals(elem_ty, cur_elem, needle_local, depth)?;
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalSet(found_idx));
        self.emit(Instruction::Br(2));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(found_idx));
    Ok(())
  }

  pub(super) fn emit_set_literal(
    &mut self,
    set_ty: &CalcitTypeAnnotation,
    fallback_elem_ty: Option<&CalcitTypeAnnotation>,
    elements: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let mut elem_acc = extract_set_elem_type(set_ty)
      .or_else(|| fallback_elem_ty.map(|t| Arc::new(t.clone())))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let mut evaluated: Vec<(u32, ValType)> = Vec::with_capacity(elements.len());
    let mut any_elem_heap = false;
    for elem in elements {
      let elem_eff = self.effective_type(elem);
      elem_acc = merge_type_evidence(&elem_acc, &elem_eff);
      if effective_ownership(elem.ownership, elem_eff.as_ref()).is_heap_managed() {
        any_elem_heap = true;
      }
      let v_ty = wasm_val_type(elem_eff.as_ref());
      self.emit_expr(elem)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated.push((tmp, v_ty));
    }

    let is_heap = if !elements.is_empty() {
      any_elem_heap || classify_ownership(elem_acc.as_ref()).is_heap_managed()
    } else {
      classify_ownership(elem_acc.as_ref()).is_heap_managed()
    };
    let desc_id = if is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };
    let cap = elements.len() as i32;
    let total_bytes = (16 + cap * 8).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);

    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(cap));
    self.emit(Instruction::I32Store(mem_i32(12)));

    for (elem_tmp, v_ty) in evaluated {
      self.emit_set_find_index_with_depth(ptr, elem_tmp, elem_acc.as_ref(), 0)?;
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      if is_heap {
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::Else);
      {
        let cur_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(cur_len));

        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::LocalGet(cur_len));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit_store_slot(16, v_ty);

        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::LocalGet(cur_len));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Store(mem_i32(8)));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(super) fn emit_set_contains(&mut self, set_expr: &PerceusExpr, elem_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let set_eff = self.effective_type(set_expr);
    let elem_eff = self.effective_type(elem_expr);
    let raw_elem = extract_set_elem_type(set_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let merged_elem = merge_type_evidence(&raw_elem, &elem_eff);
    let elem_val_ty = wasm_val_type(merged_elem.as_ref());
    let elem_is_heap = effective_ownership(elem_expr.ownership, merged_elem.as_ref()).is_heap_managed();

    self.emit_expr(set_expr)?;
    let set_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(set_tmp));

    self.emit_expr(elem_expr)?;
    let elem_tmp = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalSet(elem_tmp));

    self.emit_set_find_index_with_depth(set_tmp, elem_tmp, merged_elem.as_ref(), 0)?;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(res_tmp));

    if elem_is_heap {
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(set_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  pub(super) fn emit_set_include_one(
    &mut self,
    set_local: u32,
    elem_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let elem_is_heap = classify_ownership(elem_ty).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    self.emit_set_find_index_with_depth(set_local, elem_local, elem_ty, 0)?;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      if elem_is_heap {
        self.emit(Instruction::LocalGet(elem_local));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(set_local));
    }
    self.emit(Instruction::Else);
    {
      let old_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(set_local));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(old_len));

      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(set_local));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
      self.emit(Instruction::LocalTee(dst_tmp));
      self.emit(Instruction::LocalGet(old_len));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(elem_local));
      self.emit_store_slot(16, elem_val_ty);
      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let out_set = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(out_set));
    Ok(out_set)
  }

  pub(super) fn emit_set_include(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    set_expr: &PerceusExpr,
    item_exprs: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let set_eff = self.effective_type(set_expr);
    let mut elem_acc = extract_set_elem_type(set_eff.as_ref())
      .or_else(|| extract_set_elem_type(expr_ty))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    for item in item_exprs {
      let it_eff = self.effective_type(item);
      elem_acc = merge_type_evidence(&elem_acc, &it_eff);
    }
    let elem_val_ty = wasm_val_type(elem_acc.as_ref());

    self.emit_expr(set_expr)?;
    let mut set_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(set_tmp));

    let mut item_tmps = Vec::with_capacity(item_exprs.len());
    for item in item_exprs {
      self.emit_expr(item)?;
      let tmp = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalSet(tmp));
      item_tmps.push(tmp);
    }

    for item_tmp in item_tmps {
      set_tmp = self.emit_set_include_one(set_tmp, item_tmp, elem_acc.as_ref())?;
    }

    self.emit(Instruction::LocalGet(set_tmp));
    Ok(())
  }

  pub(super) fn emit_set_exclude(&mut self, set_expr: &PerceusExpr, item_exprs: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    let set_eff = self.effective_type(set_expr);
    let set_elem_ty = extract_set_elem_type(set_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let mut elem_acc = set_elem_ty;
    if matches!(elem_acc.as_ref(), CalcitTypeAnnotation::Never) {
      for item in item_exprs {
        let it_eff = self.effective_type(item);
        elem_acc = merge_type_evidence(&elem_acc, &it_eff);
      }
    }
    let elem_val_ty = wasm_val_type(elem_acc.as_ref());
    let elem_is_heap = classify_ownership(elem_acc.as_ref()).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    self.emit_expr(set_expr)?;
    let set_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(set_tmp));

    let mut item_tmps = Vec::with_capacity(item_exprs.len());
    for item in item_exprs {
      let it_eff = self.effective_type(item);
      let it_vt = wasm_val_type(it_eff.as_ref());
      let it_heap = effective_ownership(item.ownership, it_eff.as_ref()).is_heap_managed() && it_vt == ValType::I32;
      let disjoint_i32 = it_vt == ValType::I32
        && elem_val_ty == ValType::I32
        && !it_heap
        && !elem_is_heap
        && std::mem::discriminant(it_eff.as_ref()) != std::mem::discriminant(elem_acc.as_ref())
        && matches!(
          it_eff.as_ref(),
          CalcitTypeAnnotation::Bool | CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Unit
        )
        && matches!(
          elem_acc.as_ref(),
          CalcitTypeAnnotation::Bool | CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Unit
        );
      self.emit_expr(item)?;
      if it_vt != elem_val_ty || disjoint_i32 {
        if it_heap {
          self.emit(Instruction::Call(FN_RC_DROP));
        } else {
          self.emit(Instruction::Drop);
        }
      } else {
        let tmp = self.alloc_local(elem_val_ty);
        self.emit(Instruction::LocalSet(tmp));
        item_tmps.push(tmp);
      }
    }

    for item_tmp in item_tmps {
      let idx_tmp = self.alloc_local(ValType::I32);
      self.emit_set_find_index_with_depth(set_tmp, item_tmp, elem_acc.as_ref(), 0)?;
      self.emit(Instruction::LocalSet(idx_tmp));
      if elem_is_heap {
        self.emit(Instruction::LocalGet(item_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(set_tmp));
        self.emit(Instruction::LocalGet(idx_tmp));
        self.emit(Instruction::I32Const(desc_id));
        self.emit(Instruction::Call(FN_SET_REMOVE_AT));
        self.emit(Instruction::LocalSet(set_tmp));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit(Instruction::LocalGet(set_tmp));
    Ok(())
  }

  pub(super) fn emit_map_find_index_with_depth(
    &mut self,
    map_local: u32,
    key_local: u32,
    key_ty: &CalcitTypeAnnotation,
    depth: usize,
  ) -> Result<(), PerceusCodegenError> {
    let key_val_ty = wasm_val_type(key_ty);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(map_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let i_tmp = self.alloc_local(ValType::I32);
    let found_idx = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::I32Const(-1));
    self.emit(Instruction::LocalSet(found_idx));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let cur_key = self.alloc_local(key_val_ty);
      self.emit(Instruction::LocalGet(map_local));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, key_val_ty);
      self.emit(Instruction::LocalSet(cur_key));

      self.emit_borrowed_equals(key_ty, cur_key, key_local, depth)?;
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalSet(found_idx));
        self.emit(Instruction::Br(2));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(found_idx));
    Ok(())
  }

  pub(super) fn emit_map_put_kv(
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

    let idx_tmp = self.alloc_local(ValType::I32);
    self.emit_map_find_index_with_depth(map_local, key_local, key_ty, 0)?;
    self.emit(Instruction::LocalTee(idx_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(map_local));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::I32Const(i32::from(count_reuse)));
      self.emit(Instruction::Call(FN_MAP_PREPARE_OVERWRITE));
      self.emit(Instruction::LocalSet(dst_tmp));

      let slot_base = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalTee(slot_base));
      self.emit(Instruction::LocalGet(key_local));
      self.emit_store_slot(16, key_val_ty);

      self.emit(Instruction::LocalGet(slot_base));
      self.emit(Instruction::LocalGet(val_local));
      self.emit_store_slot(24, val_val_ty);

      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::Else);
    {
      let old_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(map_local));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(old_len));

      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(map_local));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::I32Const(i32::from(count_reuse)));
      self.emit(Instruction::Call(FN_MAP_PREPARE_INSERT));
      self.emit(Instruction::LocalSet(dst_tmp));

      let slot_base = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(old_len));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalTee(slot_base));
      self.emit(Instruction::LocalGet(key_local));
      self.emit_store_slot(16, key_val_ty);

      self.emit(Instruction::LocalGet(slot_base));
      self.emit(Instruction::LocalGet(val_local));
      self.emit_store_slot(24, val_val_ty);

      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let out_map = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(out_map));
    Ok(out_map)
  }

  pub(super) fn emit_map_literal(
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
      self.emit_expr(k_expr)?;
      let k_tmp = self.alloc_local(k_val_ty);
      self.emit(Instruction::LocalSet(k_tmp));

      self.emit_expr(v_expr)?;
      let v_tmp = self.alloc_local(v_val_ty);
      self.emit(Instruction::LocalSet(v_tmp));

      evaluated.push((k_tmp, v_tmp));
    }

    let desc_id = map_desc_id(
      classify_ownership(k_acc.as_ref()).is_heap_managed(),
      classify_ownership(v_acc.as_ref()).is_heap_managed(),
    );
    let cap = entries.len() as i32;
    let total_bytes = (16 + cap * 16).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);

    let mut ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(cap));
    self.emit(Instruction::I32Store(mem_i32(12)));

    for (k_tmp, v_tmp) in evaluated {
      ptr = self.emit_map_put_kv(ptr, k_tmp, v_tmp, k_acc.as_ref(), v_acc.as_ref(), false)?;
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(super) fn emit_pairs_map(&mut self, expr_ty: &CalcitTypeAnnotation, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let pair_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let (mut k_ty, mut v_ty) = match pair_ty.as_ref() {
      CalcitTypeAnnotation::Tuple(slots) if slots.len() >= 2 => (slots[0].clone(), slots[1].clone()),
      other => {
        if let Some(et) = extract_list_elem_type(other) {
          (et.clone(), et)
        } else {
          (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never))
        }
      }
    };
    if let Some((ek, ev)) = extract_map_kv_types(expr_ty) {
      k_ty = merge_type_evidence(&k_ty, &ek);
      v_ty = merge_type_evidence(&v_ty, &ev);
    }
    let k_vt = wasm_val_type(k_ty.as_ref());
    let v_vt = wasm_val_type(v_ty.as_ref());
    let k_is_heap = classify_ownership(k_ty.as_ref()).is_heap_managed() && k_vt == ValType::I32;
    let v_is_heap = classify_ownership(v_ty.as_ref()).is_heap_managed() && v_vt == ValType::I32;
    let map_desc = map_desc_id(k_is_heap, v_is_heap);

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let acc = self.emit_alloc_map_of_len(zero, map_desc);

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

      let pair_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load(mem_i32(16)));
      self.emit(Instruction::LocalTee(pair_ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32Const(2));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let k_tmp = self.alloc_local(k_vt);
      self.emit(Instruction::LocalGet(pair_ptr));
      self.emit_load_slot(16, k_vt);
      self.emit(Instruction::LocalSet(k_tmp));
      if k_is_heap {
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      let v_tmp = self.alloc_local(v_vt);
      self.emit(Instruction::LocalGet(pair_ptr));
      self.emit_load_slot(24, v_vt);
      self.emit(Instruction::LocalSet(v_tmp));
      if v_is_heap {
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      let next_acc = self.emit_map_put_kv(acc, k_tmp, v_tmp, k_ty.as_ref(), v_ty.as_ref(), true)?;
      self.emit(Instruction::LocalGet(next_acc));
      self.emit(Instruction::LocalSet(acc));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    if !xs_expr.borrowed {
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(acc));
    Ok(())
  }

  pub(super) fn emit_map_assoc(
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
      self.emit_expr(&pair[0])?;
      let k_tmp = self.alloc_local(k_val_ty);
      self.emit(Instruction::LocalSet(k_tmp));

      let v_eff = self.effective_type(&pair[1]);
      let v_expr_vt = wasm_val_type(v_eff.as_ref());
      self.emit_expr(&pair[1])?;
      let v_tmp = self.alloc_local(v_val_ty);
      if v_expr_vt == ValType::I32 && v_val_ty == ValType::F64 {
        let bx = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(bx));
        self.emit(Instruction::F64Load(mem_f64(16)));
        self.emit(Instruction::LocalSet(v_tmp));
        self.emit(Instruction::LocalGet(bx));
        self.emit(Instruction::Call(FN_RC_DROP));
      } else {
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

  pub(super) fn emit_map_dissoc(&mut self, map_expr: &PerceusExpr, key_exprs: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let (mut k_acc, v_acc) = extract_map_kv_types(map_eff.as_ref())
      .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
    for k_expr in key_exprs {
      let k_eff = self.effective_type(k_expr);
      k_acc = merge_type_evidence(&k_acc, &k_eff);
    }

    let k_val_ty = wasm_val_type(k_acc.as_ref());
    let k_is_heap = classify_ownership(k_acc.as_ref()).is_heap_managed();
    let v_is_heap = classify_ownership(v_acc.as_ref()).is_heap_managed();
    let desc_id = map_desc_id(k_is_heap, v_is_heap);

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    let mut k_tmps = Vec::with_capacity(key_exprs.len());
    for k_expr in key_exprs {
      self.emit_expr(k_expr)?;
      let tmp = self.alloc_local(k_val_ty);
      self.emit(Instruction::LocalSet(tmp));
      k_tmps.push(tmp);
    }

    for k_tmp in k_tmps {
      let idx_tmp = self.alloc_local(ValType::I32);
      self.emit_map_find_index_with_depth(map_tmp, k_tmp, k_acc.as_ref(), 0)?;
      self.emit(Instruction::LocalSet(idx_tmp));
      if k_is_heap {
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(map_tmp));
        self.emit(Instruction::LocalGet(idx_tmp));
        self.emit(Instruction::I32Const(desc_id));
        self.emit(Instruction::Call(FN_MAP_REMOVE_AT));
        self.emit(Instruction::LocalSet(map_tmp));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit(Instruction::LocalGet(map_tmp));
    Ok(())
  }

  /// Shared Branch 4 (heterogeneous `Tuple`) and Branch 5 (nominal `Enum`) dispatch for `contains-in?`.
  #[allow(clippy::too_many_arguments)]
  pub(super) fn emit_contains_in_tuple_and_enum_branches(
    &mut self,
    desc: u32,
    curr_ptr: u32,
    ok: u32,
    hop_is_num: Option<u32>,
    hop_f64: Option<u32>,
    is_last_const: Option<bool>,
    is_last_local: Option<u32>,
  ) {
    let Some(hop_f64) = hop_f64 else {
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(ok));
      return;
    };
    let tuple_layouts: Vec<StructLayout> = self
      .registry
      .structs
      .iter()
      .filter(|s| s.base_key == "calcit.core/Tuple")
      .cloned()
      .collect();
    let enum_layouts: Vec<EnumLayout> = self.registry.enums.clone();

    let mut open_ifs = 0usize;

    // Branch 4: Heterogeneous Tuple (`StructLayout` with `base_key == "calcit.core/Tuple"`)
    for tl in &tuple_layouts {
      self.emit(Instruction::LocalGet(desc));
      self.emit(Instruction::I32Const(tl.desc_id));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      open_ifs += 1;
      {
        let n_fields = tl.fields.len() as f64;
        if let Some(is_num) = hop_is_num {
          self.emit(Instruction::LocalGet(is_num));
        }
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::F64Const(Ieee64::from(0.0)));
        self.emit(Instruction::F64Ge);
        if hop_is_num.is_some() {
          self.emit(Instruction::I32And);
        }
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::F64Const(Ieee64::from(n_fields)));
        self.emit(Instruction::F64Lt);
        self.emit(Instruction::I32And);
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::F64Trunc);
        self.emit(Instruction::F64Eq);
        self.emit(Instruction::I32And);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        let emit_advance = |cg: &mut Self| {
          let idx_i32 = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::LocalGet(hop_f64));
          cg.emit(Instruction::I32TruncF64S);
          cg.emit(Instruction::LocalSet(idx_i32));
          let mut open_f_ifs = 0usize;
          for (fi, field) in tl.fields.iter().enumerate() {
            cg.emit(Instruction::LocalGet(idx_i32));
            cg.emit(Instruction::I32Const(fi as i32));
            cg.emit(Instruction::I32Eq);
            cg.emit(Instruction::If(BlockType::Empty));
            cg.block_depth += 1;
            open_f_ifs += 1;
            if field.ownership.is_heap_managed() && field.val_type == ValType::I32 {
              cg.emit(Instruction::LocalGet(curr_ptr));
              cg.emit(Instruction::I32Load(mem_i32(tl.field_offset(fi))));
              cg.emit(Instruction::LocalSet(curr_ptr));
            } else {
              cg.emit(Instruction::I32Const(0));
              cg.emit(Instruction::LocalSet(ok));
            }
            cg.emit(Instruction::Else);
          }
          cg.emit(Instruction::I32Const(0));
          cg.emit(Instruction::LocalSet(ok));
          for _ in 0..open_f_ifs {
            cg.emit(Instruction::End);
            cg.block_depth -= 1;
          }
        };
        if let Some(is_last) = is_last_const {
          if !is_last {
            emit_advance(self);
          }
        } else if let Some(is_last_loc) = is_last_local {
          self.emit(Instruction::LocalGet(is_last_loc));
          self.emit(Instruction::I32Eqz);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          emit_advance(self);
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(ok));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::Else);
    }

    // Branch 5: Nominal Enum (`EnumLayout`, slot 0 = variant tag, slots 1..=N = payloads)
    for el in &enum_layouts {
      self.emit(Instruction::LocalGet(desc));
      self.emit(Instruction::I32Const(el.desc_id));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      open_ifs += 1;
      {
        let var_idx = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(curr_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(var_idx));
        let mut open_v_ifs = 0usize;
        for (vi, variant) in el.variants.iter().enumerate() {
          self.emit(Instruction::LocalGet(var_idx));
          self.emit(Instruction::I32Const(vi as i32));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          open_v_ifs += 1;
          let count_f64 = (variant.payloads.len() + 1) as f64;
          if let Some(is_num) = hop_is_num {
            self.emit(Instruction::LocalGet(is_num));
          }
          self.emit(Instruction::LocalGet(hop_f64));
          self.emit(Instruction::F64Const(Ieee64::from(0.0)));
          self.emit(Instruction::F64Ge);
          if hop_is_num.is_some() {
            self.emit(Instruction::I32And);
          }
          self.emit(Instruction::LocalGet(hop_f64));
          self.emit(Instruction::F64Const(Ieee64::from(count_f64)));
          self.emit(Instruction::F64Lt);
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalGet(hop_f64));
          self.emit(Instruction::LocalGet(hop_f64));
          self.emit(Instruction::F64Trunc);
          self.emit(Instruction::F64Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          let emit_enum_advance = |cg: &mut Self| {
            let idx_i32 = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::LocalGet(hop_f64));
            cg.emit(Instruction::I32TruncF64S);
            cg.emit(Instruction::LocalSet(idx_i32));
            let mut open_p_ifs = 0usize;
            for (pi, (vt, own)) in variant.payloads.iter().enumerate() {
              cg.emit(Instruction::LocalGet(idx_i32));
              cg.emit(Instruction::I32Const((pi + 1) as i32));
              cg.emit(Instruction::I32Eq);
              cg.emit(Instruction::If(BlockType::Empty));
              cg.block_depth += 1;
              open_p_ifs += 1;
              if own.is_heap_managed() && *vt == ValType::I32 {
                cg.emit(Instruction::LocalGet(curr_ptr));
                cg.emit(Instruction::I32Load(mem_i32(EnumLayout::payload_offset(pi))));
                cg.emit(Instruction::LocalSet(curr_ptr));
              } else {
                cg.emit(Instruction::I32Const(0));
                cg.emit(Instruction::LocalSet(ok));
              }
              cg.emit(Instruction::Else);
            }
            cg.emit(Instruction::I32Const(0));
            cg.emit(Instruction::LocalSet(ok));
            for _ in 0..open_p_ifs {
              cg.emit(Instruction::End);
              cg.block_depth -= 1;
            }
          };
          if let Some(is_last) = is_last_const {
            if !is_last {
              emit_enum_advance(self);
            }
          } else if let Some(is_last_loc) = is_last_local {
            self.emit(Instruction::LocalGet(is_last_loc));
            self.emit(Instruction::I32Eqz);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            emit_enum_advance(self);
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
          self.emit(Instruction::Else);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(ok));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::Else);
        }
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(ok));
        for _ in 0..open_v_ifs {
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
      }
      self.emit(Instruction::Else);
    }

    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(ok));
    for _ in 0..open_ifs {
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
  }

  pub(super) fn emit_contains_in(&mut self, xs_expr: &PerceusExpr, path_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let xs_vt = wasm_val_type(xs_eff.as_ref());
    let xs_is_heap = effective_ownership(xs_expr.ownership, xs_eff.as_ref()).is_heap_managed() && xs_vt == ValType::I32;
    let root_map_key_ty: Option<Arc<CalcitTypeAnnotation>> = match xs_eff.as_ref() {
      CalcitTypeAnnotation::Map(k, _) => Some(k.clone()),
      _ => None,
    };

    let static_hops: Option<&[PerceusExpr]> = match &path_expr.kind {
      PerceusExprKind::ListLiteral { elements, .. } => Some(elements.as_slice()),
      PerceusExprKind::CallDirect {
        callee_ns,
        callee_def,
        args,
      } if callee_ns.as_ref() == "calcit.core" && callee_def.as_ref() == "&tuple" => Some(args.as_slice()),
      PerceusExprKind::CallProc {
        proc: CalcitProc::List,
        args,
      } => Some(args.as_slice()),
      _ => None,
    };
    if let Some(hops) = static_hops {
      self.emit_expr(xs_expr)?;
      if hops.is_empty() {
        if xs_is_heap {
          self.emit(Instruction::Call(FN_RC_DROP));
        } else {
          self.emit(Instruction::Drop);
        }
        self.emit(Instruction::I32Const(1));
        return Ok(());
      }
      if !xs_is_heap {
        self.emit(Instruction::Drop);
        for hop in hops {
          let h_eff = self.effective_type(hop);
          self.emit_expr(hop)?;
          if effective_ownership(hop.ownership, h_eff.as_ref()).is_heap_managed() && wasm_val_type(h_eff.as_ref()) == ValType::I32 {
            self.emit(Instruction::Call(FN_RC_DROP));
          } else {
            self.emit(Instruction::Drop);
          }
        }
        self.emit(Instruction::I32Const(0));
        return Ok(());
      }

      let root_ptr = self.alloc_local(ValType::I32);
      let curr_ptr = self.alloc_local(ValType::I32);
      let ok = self.alloc_local(ValType::I32);
      let desc = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalTee(root_ptr));
      self.emit(Instruction::LocalSet(curr_ptr));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(ok));

      for (hop_idx, hop) in hops.iter().enumerate() {
        let is_last = hop_idx + 1 == hops.len();
        let h_eff = self.effective_type(hop);
        let h_vt = wasm_val_type(h_eff.as_ref());
        let h_is_heap = effective_ownership(hop.ownership, h_eff.as_ref()).is_heap_managed() && h_vt == ValType::I32;
        self.emit_expr(hop)?;
        let h_tmp = self.alloc_local(h_vt);
        self.emit(Instruction::LocalSet(h_tmp));

        self.emit(Instruction::LocalGet(ok));
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          // Unwrap `DESC_ANY` wrapper if `curr_ptr` is boxed.
          self.emit(Instruction::LocalGet(curr_ptr));
          self.emit(Instruction::I32Load(mem_i32(4)));
          self.emit(Instruction::I32Const(0xFFFF));
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalTee(desc));
          self.emit(Instruction::I32Const(DESC_ANY));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(curr_ptr));
          self.emit(Instruction::I32Load(mem_i32(12)));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(curr_ptr));
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::LocalTee(curr_ptr));
          self.emit(Instruction::I32Load(mem_i32(4)));
          self.emit(Instruction::I32Const(0xFFFF));
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalSet(desc));
          self.emit(Instruction::Else);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(ok));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit(Instruction::LocalGet(ok));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          {
            // Branch 1: List (`DESC_LIST_SCALAR` or `DESC_LIST_HEAP`)
            self.emit(Instruction::LocalGet(desc));
            self.emit(Instruction::I32Const(DESC_LIST_SCALAR));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::LocalGet(desc));
            self.emit(Instruction::I32Const(DESC_LIST_HEAP));
            self.emit(Instruction::I32LeU);
            self.emit(Instruction::I32And);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            if h_vt == ValType::F64 {
              let len_f64 = self.alloc_local(ValType::F64);
              self.emit(Instruction::LocalGet(curr_ptr));
              self.emit(Instruction::I32Load(mem_i32(8)));
              self.emit(Instruction::F64ConvertI32U);
              self.emit(Instruction::LocalSet(len_f64));
              self.emit(Instruction::LocalGet(h_tmp));
              self.emit(Instruction::F64Const(Ieee64::from(0.0)));
              self.emit(Instruction::F64Ge);
              self.emit(Instruction::LocalGet(h_tmp));
              self.emit(Instruction::LocalGet(len_f64));
              self.emit(Instruction::F64Lt);
              self.emit(Instruction::I32And);
              self.emit(Instruction::LocalGet(h_tmp));
              self.emit(Instruction::LocalGet(h_tmp));
              self.emit(Instruction::F64Trunc);
              self.emit(Instruction::F64Eq);
              self.emit(Instruction::I32And);
              self.emit(Instruction::If(BlockType::Empty));
              self.block_depth += 1;
              if !is_last {
                self.emit(Instruction::LocalGet(desc));
                self.emit(Instruction::I32Const(DESC_LIST_HEAP));
                self.emit(Instruction::I32Eq);
                self.emit(Instruction::If(BlockType::Empty));
                self.block_depth += 1;
                self.emit(Instruction::LocalGet(curr_ptr));
                self.emit(Instruction::LocalGet(h_tmp));
                self.emit(Instruction::I32TruncF64S);
                self.emit(Instruction::I32Const(3));
                self.emit(Instruction::I32Shl);
                self.emit(Instruction::I32Add);
                self.emit(Instruction::I32Load(mem_i32(16)));
                self.emit(Instruction::LocalSet(curr_ptr));
                self.emit(Instruction::Else);
                self.emit(Instruction::I32Const(0));
                self.emit(Instruction::LocalSet(ok));
                self.emit(Instruction::End);
                self.block_depth -= 1;
              }
              self.emit(Instruction::Else);
              self.emit(Instruction::I32Const(0));
              self.emit(Instruction::LocalSet(ok));
              self.emit(Instruction::End);
              self.block_depth -= 1;
            } else {
              self.emit(Instruction::I32Const(0));
              self.emit(Instruction::LocalSet(ok));
            }
            self.emit(Instruction::Else);

            // Branch 2: Map (`DESC_MAP_SS..=DESC_MAP_HH`)
            self.emit(Instruction::LocalGet(desc));
            self.emit(Instruction::I32Const(DESC_MAP_SS));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::LocalGet(desc));
            self.emit(Instruction::I32Const(DESC_MAP_HH));
            self.emit(Instruction::I32LeU);
            self.emit(Instruction::I32And);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            {
              // When hop 0 targets a statically-known Map<K, V>, verify scalar key family matches
              // so e.g. `{false: 7}` with `[0]` does not match on raw i32/f64 bit overlap.
              let static_scalar_mismatch = if hop_idx == 0
                && !h_is_heap
                && let Some(ref map_k) = root_map_key_ty
              {
                matches!(
                  (map_k.as_ref(), h_eff.as_ref()),
                  (
                    CalcitTypeAnnotation::Number
                      | CalcitTypeAnnotation::Bool
                      | CalcitTypeAnnotation::Tag
                      | CalcitTypeAnnotation::Symbol
                      | CalcitTypeAnnotation::Nil,
                    CalcitTypeAnnotation::Number
                      | CalcitTypeAnnotation::Bool
                      | CalcitTypeAnnotation::Tag
                      | CalcitTypeAnnotation::Symbol
                      | CalcitTypeAnnotation::Nil,
                  ) if map_k.as_ref() != h_eff.as_ref()
                )
              } else {
                false
              };
              let key_compat = self.alloc_local(ValType::I32);
              if static_scalar_mismatch {
                self.emit(Instruction::I32Const(0));
              } else {
                self.emit(Instruction::LocalGet(desc));
                self.emit(Instruction::I32Const(DESC_MAP_HS));
                self.emit(Instruction::I32Eq);
                self.emit(Instruction::LocalGet(desc));
                self.emit(Instruction::I32Const(DESC_MAP_HH));
                self.emit(Instruction::I32Eq);
                self.emit(Instruction::I32Or);
                if !h_is_heap {
                  self.emit(Instruction::I32Eqz);
                }
              }
              self.emit(Instruction::LocalSet(key_compat));

              self.emit(Instruction::LocalGet(key_compat));
              self.emit(Instruction::If(BlockType::Empty));
              self.block_depth += 1;
              {
                let idx = self.alloc_local(ValType::I32);
                self.emit_map_find_index_with_depth(curr_ptr, h_tmp, h_eff.as_ref(), 0)?;
                self.emit(Instruction::LocalTee(idx));
                self.emit(Instruction::I32Const(0));
                self.emit(Instruction::I32GeS);
                self.emit(Instruction::If(BlockType::Empty));
                self.block_depth += 1;
                if !is_last {
                  self.emit(Instruction::LocalGet(desc));
                  self.emit(Instruction::I32Const(DESC_MAP_SH));
                  self.emit(Instruction::I32Eq);
                  self.emit(Instruction::LocalGet(desc));
                  self.emit(Instruction::I32Const(DESC_MAP_HH));
                  self.emit(Instruction::I32Eq);
                  self.emit(Instruction::I32Or);
                  self.emit(Instruction::If(BlockType::Empty));
                  self.block_depth += 1;
                  self.emit(Instruction::LocalGet(curr_ptr));
                  self.emit(Instruction::LocalGet(idx));
                  self.emit(Instruction::I32Const(4));
                  self.emit(Instruction::I32Shl);
                  self.emit(Instruction::I32Add);
                  self.emit(Instruction::I32Load(mem_i32(24)));
                  self.emit(Instruction::LocalSet(curr_ptr));
                  self.emit(Instruction::Else);
                  self.emit(Instruction::I32Const(0));
                  self.emit(Instruction::LocalSet(ok));
                  self.emit(Instruction::End);
                  self.block_depth -= 1;
                }
                self.emit(Instruction::Else);
                self.emit(Instruction::I32Const(0));
                self.emit(Instruction::LocalSet(ok));
                self.emit(Instruction::End);
                self.block_depth -= 1;
              }
              self.emit(Instruction::Else);
              self.emit(Instruction::I32Const(0));
              self.emit(Instruction::LocalSet(ok));
              self.emit(Instruction::End);
              self.block_depth -= 1;
            }
            self.emit(Instruction::Else);

            // Branch 3: AnonymousEnum (`DESC_ANON_ENUM`)
            self.emit(Instruction::LocalGet(desc));
            self.emit(Instruction::I32Const(DESC_ANON_ENUM));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            if h_vt == ValType::F64 {
              let count_f64 = self.alloc_local(ValType::F64);
              self.emit(Instruction::LocalGet(curr_ptr));
              self.emit(Instruction::I32Load(mem_i32(12)));
              self.emit(Instruction::I32Const(1));
              self.emit(Instruction::I32Add);
              self.emit(Instruction::F64ConvertI32U);
              self.emit(Instruction::LocalSet(count_f64));
              self.emit(Instruction::LocalGet(h_tmp));
              self.emit(Instruction::F64Const(Ieee64::from(0.0)));
              self.emit(Instruction::F64Ge);
              self.emit(Instruction::LocalGet(h_tmp));
              self.emit(Instruction::LocalGet(count_f64));
              self.emit(Instruction::F64Lt);
              self.emit(Instruction::I32And);
              self.emit(Instruction::LocalGet(h_tmp));
              self.emit(Instruction::LocalGet(h_tmp));
              self.emit(Instruction::F64Trunc);
              self.emit(Instruction::F64Eq);
              self.emit(Instruction::I32And);
              self.emit(Instruction::If(BlockType::Empty));
              self.block_depth += 1;
              if !is_last {
                let idx_i32 = self.alloc_local(ValType::I32);
                self.emit(Instruction::LocalGet(h_tmp));
                self.emit(Instruction::I32TruncF64S);
                self.emit(Instruction::LocalTee(idx_i32));
                self.emit(Instruction::I32Const(0));
                self.emit(Instruction::I32GtS);
                self.emit(Instruction::If(BlockType::Empty));
                self.block_depth += 1;
                let slot_addr = self.alloc_local(ValType::I32);
                self.emit(Instruction::LocalGet(curr_ptr));
                self.emit(Instruction::LocalGet(idx_i32));
                self.emit(Instruction::I32Const(1));
                self.emit(Instruction::I32Sub);
                self.emit(Instruction::I32Const(4));
                self.emit(Instruction::I32Shl);
                self.emit(Instruction::I32Add);
                self.emit(Instruction::LocalTee(slot_addr));
                self.emit(Instruction::I32Load(mem_i32(20)));
                self.emit(Instruction::If(BlockType::Empty));
                self.block_depth += 1;
                self.emit(Instruction::LocalGet(slot_addr));
                self.emit(Instruction::I32Load(mem_i32(24)));
                self.emit(Instruction::LocalSet(curr_ptr));
                self.emit(Instruction::Else);
                self.emit(Instruction::I32Const(0));
                self.emit(Instruction::LocalSet(ok));
                self.emit(Instruction::End);
                self.block_depth -= 1;
                self.emit(Instruction::Else);
                self.emit(Instruction::I32Const(0));
                self.emit(Instruction::LocalSet(ok));
                self.emit(Instruction::End);
                self.block_depth -= 1;
              }
              self.emit(Instruction::Else);
              self.emit(Instruction::I32Const(0));
              self.emit(Instruction::LocalSet(ok));
              self.emit(Instruction::End);
              self.block_depth -= 1;
            } else {
              self.emit(Instruction::I32Const(0));
              self.emit(Instruction::LocalSet(ok));
            }
            self.emit(Instruction::Else);
            // Branch 4 & 5: Heterogeneous Tuple & Nominal Enum
            self.emit_contains_in_tuple_and_enum_branches(
              desc,
              curr_ptr,
              ok,
              None,
              (h_vt == ValType::F64).then_some(h_tmp),
              Some(is_last),
              None,
            );
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;

        if h_is_heap {
          self.emit(Instruction::LocalGet(h_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
        }
      }

      self.emit(Instruction::LocalGet(root_ptr));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(ok));
      return Ok(());
    }

    let path_eff = self.effective_type(path_expr);
    let path_tuple_layout: Option<StructLayout> = self
      .resolve_struct_layout(None, path_eff.as_ref(), None)
      .ok()
      .filter(|l| l.base_key == "calcit.core/Tuple")
      .cloned();
    let p_elem_ty = extract_list_elem_type(path_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Any));
    let p_elem_vt = wasm_val_type(p_elem_ty.as_ref());
    let p_elem_is_any =
      matches!(p_elem_ty.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic) || p_elem_ty.resolve_to_union().is_some();
    let p_elem_is_heap = classify_ownership(p_elem_ty.as_ref()).is_heap_managed() && p_elem_vt == ValType::I32;

    self.emit_expr(xs_expr)?;
    let root_ptr = self.alloc_local(xs_vt);
    self.emit(Instruction::LocalSet(root_ptr));

    self.emit_expr(path_expr)?;
    let path_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(path_ptr));

    let path_len = self.alloc_local(ValType::I32);
    if let Some(ref tl) = path_tuple_layout {
      self.emit(Instruction::I32Const(tl.fields.len() as i32));
    } else {
      self.emit(Instruction::LocalGet(path_ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
    }
    self.emit(Instruction::LocalSet(path_len));

    if !xs_is_heap {
      let is_empty = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(path_len));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::LocalSet(is_empty));
      self.emit(Instruction::LocalGet(path_ptr));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(is_empty));
      return Ok(());
    }

    let curr_ptr = self.alloc_local(ValType::I32);
    let ok = self.alloc_local(ValType::I32);
    let desc = self.alloc_local(ValType::I32);
    let hop_i = self.alloc_local(ValType::I32);
    let is_last = self.alloc_local(ValType::I32);
    let num_any_id = self.registry.lookup_any_type_id(&CalcitTypeAnnotation::Number, "").unwrap_or(-1);
    let tag_any_id = self.registry.lookup_any_type_id(&CalcitTypeAnnotation::Tag, "").unwrap_or(-1);
    let str_any_id = self.registry.lookup_any_type_id(&CalcitTypeAnnotation::String, "").unwrap_or(-1);
    let bool_any_id = self.registry.lookup_any_type_id(&CalcitTypeAnnotation::Bool, "").unwrap_or(-1);

    self.emit(Instruction::LocalGet(root_ptr));
    self.emit(Instruction::LocalSet(curr_ptr));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::LocalSet(ok));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(hop_i));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(hop_i));
      self.emit(Instruction::LocalGet(path_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(ok));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(hop_i));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(path_len));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::LocalSet(is_last));

      // Unwrap `DESC_ANY` on `curr_ptr` if boxed.
      self.emit(Instruction::LocalGet(curr_ptr));
      self.emit(Instruction::I32Load(mem_i32(4)));
      self.emit(Instruction::I32Const(0xFFFF));
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalTee(desc));
      self.emit(Instruction::I32Const(DESC_ANY));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(curr_ptr));
      self.emit(Instruction::I32Load(mem_i32(12)));
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(curr_ptr));
      self.emit(Instruction::I32Load(mem_i32(16)));
      self.emit(Instruction::LocalTee(curr_ptr));
      self.emit(Instruction::I32Load(mem_i32(4)));
      self.emit(Instruction::I32Const(0xFFFF));
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalSet(desc));
      self.emit(Instruction::Else);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(ok));
      self.emit(Instruction::Br(3));
      self.emit(Instruction::End);
      self.block_depth -= 1;
      self.emit(Instruction::End);
      self.block_depth -= 1;

      // Decode hop into (hop_is_num, hop_f64, hop_is_tag, hop_tag_i32, hop_is_str, hop_str_i32, hop_is_bool, hop_bool_i32).
      let hop_is_num = self.alloc_local(ValType::I32);
      let hop_f64 = self.alloc_local(ValType::F64);
      let hop_is_tag = self.alloc_local(ValType::I32);
      let hop_tag_i32 = self.alloc_local(ValType::I32);
      let hop_is_str = self.alloc_local(ValType::I32);
      let hop_str_i32 = self.alloc_local(ValType::I32);
      let hop_is_bool = self.alloc_local(ValType::I32);
      let hop_bool_i32 = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(hop_is_num));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(hop_is_tag));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(hop_is_str));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(hop_is_bool));

      let emit_decode_any_hop = |cg: &mut Self, any_ptr_loc: u32| {
        let any_tid = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalGet(any_ptr_loc));
        cg.emit(Instruction::I32Load(mem_i32(8)));
        cg.emit(Instruction::LocalSet(any_tid));
        cg.emit(Instruction::LocalGet(any_tid));
        cg.emit(Instruction::I32Const(num_any_id));
        cg.emit(Instruction::I32Eq);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(1));
        cg.emit(Instruction::LocalSet(hop_is_num));
        cg.emit(Instruction::LocalGet(any_ptr_loc));
        cg.emit(Instruction::F64Load(mem_f64(16)));
        cg.emit(Instruction::LocalSet(hop_f64));
        cg.emit(Instruction::Else);
        cg.emit(Instruction::LocalGet(any_tid));
        cg.emit(Instruction::I32Const(tag_any_id));
        cg.emit(Instruction::I32Eq);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(1));
        cg.emit(Instruction::LocalSet(hop_is_tag));
        cg.emit(Instruction::LocalGet(any_ptr_loc));
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::LocalSet(hop_tag_i32));
        cg.emit(Instruction::Else);
        cg.emit(Instruction::LocalGet(any_tid));
        cg.emit(Instruction::I32Const(str_any_id));
        cg.emit(Instruction::I32Eq);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(1));
        cg.emit(Instruction::LocalSet(hop_is_str));
        cg.emit(Instruction::LocalGet(any_ptr_loc));
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::LocalSet(hop_str_i32));
        cg.emit(Instruction::Else);
        cg.emit(Instruction::LocalGet(any_tid));
        cg.emit(Instruction::I32Const(bool_any_id));
        cg.emit(Instruction::I32Eq);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(1));
        cg.emit(Instruction::LocalSet(hop_is_bool));
        cg.emit(Instruction::LocalGet(any_ptr_loc));
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::LocalSet(hop_bool_i32));
        cg.emit(Instruction::End);
        cg.block_depth -= 1;
        cg.emit(Instruction::End);
        cg.block_depth -= 1;
        cg.emit(Instruction::End);
        cg.block_depth -= 1;
        cg.emit(Instruction::End);
        cg.block_depth -= 1;
      };

      if let Some(ref tl) = path_tuple_layout {
        let mut open_slot_ifs = 0usize;
        for (fi, field) in tl.fields.iter().enumerate() {
          self.emit(Instruction::LocalGet(hop_i));
          self.emit(Instruction::I32Const(fi as i32));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          open_slot_ifs += 1;
          let slot_off = tl.field_offset(fi);
          let f_is_any = matches!(field.ty.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic)
            || field.ty.resolve_to_union().is_some();
          if f_is_any {
            let any_slot = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalGet(path_ptr));
            self.emit(Instruction::I32Load(mem_i32(slot_off)));
            self.emit(Instruction::LocalSet(any_slot));
            emit_decode_any_hop(self, any_slot);
          } else if field.val_type == ValType::F64 {
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::LocalSet(hop_is_num));
            self.emit(Instruction::LocalGet(path_ptr));
            self.emit(Instruction::F64Load(mem_f64(slot_off)));
            self.emit(Instruction::LocalSet(hop_f64));
          } else if matches!(field.ty.as_ref(), CalcitTypeAnnotation::Tag) {
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::LocalSet(hop_is_tag));
            self.emit(Instruction::LocalGet(path_ptr));
            self.emit(Instruction::I32Load(mem_i32(slot_off)));
            self.emit(Instruction::LocalSet(hop_tag_i32));
          } else if matches!(field.ty.as_ref(), CalcitTypeAnnotation::String) {
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::LocalSet(hop_is_str));
            self.emit(Instruction::LocalGet(path_ptr));
            self.emit(Instruction::I32Load(mem_i32(slot_off)));
            self.emit(Instruction::LocalSet(hop_str_i32));
          } else if matches!(field.ty.as_ref(), CalcitTypeAnnotation::Bool) {
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::LocalSet(hop_is_bool));
            self.emit(Instruction::LocalGet(path_ptr));
            self.emit(Instruction::I32Load(mem_i32(slot_off)));
            self.emit(Instruction::LocalSet(hop_bool_i32));
          }
          self.emit(Instruction::Else);
        }
        for _ in 0..open_slot_ifs {
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
      } else {
        // Load hop key from `path_ptr[16 + hop_i * 8]`.
        let hop_raw = self.alloc_local(p_elem_vt);
        self.emit(Instruction::LocalGet(path_ptr));
        self.emit(Instruction::LocalGet(hop_i));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, p_elem_vt);
        self.emit(Instruction::LocalSet(hop_raw));

        if p_elem_is_any {
          emit_decode_any_hop(self, hop_raw);
        } else if p_elem_vt == ValType::F64 {
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(hop_is_num));
          self.emit(Instruction::LocalGet(hop_raw));
          self.emit(Instruction::LocalSet(hop_f64));
        } else if matches!(p_elem_ty.as_ref(), CalcitTypeAnnotation::Tag) {
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(hop_is_tag));
          self.emit(Instruction::LocalGet(hop_raw));
          self.emit(Instruction::LocalSet(hop_tag_i32));
        } else if matches!(p_elem_ty.as_ref(), CalcitTypeAnnotation::String) {
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(hop_is_str));
          self.emit(Instruction::LocalGet(hop_raw));
          self.emit(Instruction::LocalSet(hop_str_i32));
        } else if matches!(p_elem_ty.as_ref(), CalcitTypeAnnotation::Bool) {
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(hop_is_bool));
          self.emit(Instruction::LocalGet(hop_raw));
          self.emit(Instruction::LocalSet(hop_bool_i32));
        } else {
          let _ = p_elem_is_heap;
        }
      }

      // Branch 1: List (`DESC_LIST_SCALAR` or `DESC_LIST_HEAP`)
      self.emit(Instruction::LocalGet(desc));
      self.emit(Instruction::I32Const(DESC_LIST_SCALAR));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::LocalGet(desc));
      self.emit(Instruction::I32Const(DESC_LIST_HEAP));
      self.emit(Instruction::I32LeU);
      self.emit(Instruction::I32And);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        let len_f64 = self.alloc_local(ValType::F64);
        self.emit(Instruction::LocalGet(curr_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::F64ConvertI32U);
        self.emit(Instruction::LocalSet(len_f64));
        self.emit(Instruction::LocalGet(hop_is_num));
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::F64Const(Ieee64::from(0.0)));
        self.emit(Instruction::F64Ge);
        self.emit(Instruction::I32And);
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::LocalGet(len_f64));
        self.emit(Instruction::F64Lt);
        self.emit(Instruction::I32And);
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::F64Trunc);
        self.emit(Instruction::F64Eq);
        self.emit(Instruction::I32And);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(is_last));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(desc));
        self.emit(Instruction::I32Const(DESC_LIST_HEAP));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(curr_ptr));
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::I32TruncF64S);
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load(mem_i32(16)));
        self.emit(Instruction::LocalSet(curr_ptr));
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(ok));
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(ok));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::Else);

      // Branch 2: Map (`DESC_MAP_SS..=DESC_MAP_HH`)
      self.emit(Instruction::LocalGet(desc));
      self.emit(Instruction::I32Const(DESC_MAP_SS));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::LocalGet(desc));
      self.emit(Instruction::I32Const(DESC_MAP_HH));
      self.emit(Instruction::I32LeU);
      self.emit(Instruction::I32And);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        let idx = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(-1));
        self.emit(Instruction::LocalSet(idx));

        let k_is_heap_map = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(desc));
        self.emit(Instruction::I32Const(DESC_MAP_HS));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::LocalGet(desc));
        self.emit(Instruction::I32Const(DESC_MAP_HH));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::LocalSet(k_is_heap_map));

        // On hop 0 with a statically known root Map<K, V>, guard scalar key family compatibility.
        let allow_root_scalar = |cg: &mut Self, target: &CalcitTypeAnnotation| {
          if let Some(ref map_k) = root_map_key_ty
            && matches!(
              map_k.as_ref(),
              CalcitTypeAnnotation::Number
                | CalcitTypeAnnotation::Bool
                | CalcitTypeAnnotation::Tag
                | CalcitTypeAnnotation::Symbol
                | CalcitTypeAnnotation::Nil
            )
            && map_k.as_ref() != target
          {
            cg.emit(Instruction::LocalGet(hop_i));
            cg.emit(Instruction::I32Const(0));
            cg.emit(Instruction::I32Ne);
            cg.emit(Instruction::I32And);
          }
        };

        // Tag key lookup on scalar-key map
        self.emit(Instruction::LocalGet(hop_is_tag));
        self.emit(Instruction::LocalGet(k_is_heap_map));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::I32And);
        allow_root_scalar(self, &CalcitTypeAnnotation::Tag);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit_map_find_index_with_depth(curr_ptr, hop_tag_i32, &CalcitTypeAnnotation::Tag, 0)?;
        self.emit(Instruction::LocalSet(idx));
        self.emit(Instruction::Else);
        // String key lookup on heap-key map
        self.emit(Instruction::LocalGet(hop_is_str));
        self.emit(Instruction::LocalGet(k_is_heap_map));
        self.emit(Instruction::I32And);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit_map_find_index_with_depth(curr_ptr, hop_str_i32, &CalcitTypeAnnotation::String, 0)?;
        self.emit(Instruction::LocalSet(idx));
        self.emit(Instruction::Else);
        // Number key lookup on scalar-key map
        self.emit(Instruction::LocalGet(hop_is_num));
        self.emit(Instruction::LocalGet(k_is_heap_map));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::I32And);
        allow_root_scalar(self, &CalcitTypeAnnotation::Number);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit_map_find_index_with_depth(curr_ptr, hop_f64, &CalcitTypeAnnotation::Number, 0)?;
        self.emit(Instruction::LocalSet(idx));
        self.emit(Instruction::Else);
        // Bool key lookup on scalar-key map
        self.emit(Instruction::LocalGet(hop_is_bool));
        self.emit(Instruction::LocalGet(k_is_heap_map));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::I32And);
        allow_root_scalar(self, &CalcitTypeAnnotation::Bool);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit_map_find_index_with_depth(curr_ptr, hop_bool_i32, &CalcitTypeAnnotation::Bool, 0)?;
        self.emit(Instruction::LocalSet(idx));
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::I32GeS);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(is_last));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(desc));
        self.emit(Instruction::I32Const(DESC_MAP_SH));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::LocalGet(desc));
        self.emit(Instruction::I32Const(DESC_MAP_HH));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(curr_ptr));
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load(mem_i32(24)));
        self.emit(Instruction::LocalSet(curr_ptr));
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(ok));
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(ok));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::Else);

      // Branch 3: AnonymousEnum (`DESC_ANON_ENUM`)
      self.emit(Instruction::LocalGet(desc));
      self.emit(Instruction::I32Const(DESC_ANON_ENUM));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        let count_f64 = self.alloc_local(ValType::F64);
        self.emit(Instruction::LocalGet(curr_ptr));
        self.emit(Instruction::I32Load(mem_i32(12)));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::F64ConvertI32U);
        self.emit(Instruction::LocalSet(count_f64));
        self.emit(Instruction::LocalGet(hop_is_num));
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::F64Const(Ieee64::from(0.0)));
        self.emit(Instruction::F64Ge);
        self.emit(Instruction::I32And);
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::LocalGet(count_f64));
        self.emit(Instruction::F64Lt);
        self.emit(Instruction::I32And);
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::F64Trunc);
        self.emit(Instruction::F64Eq);
        self.emit(Instruction::I32And);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(is_last));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        let idx_i32 = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(hop_f64));
        self.emit(Instruction::I32TruncF64S);
        self.emit(Instruction::LocalTee(idx_i32));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::I32GtS);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        let slot_addr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(curr_ptr));
        self.emit(Instruction::LocalGet(idx_i32));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalTee(slot_addr));
        self.emit(Instruction::I32Load(mem_i32(20)));
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(slot_addr));
        self.emit(Instruction::I32Load(mem_i32(24)));
        self.emit(Instruction::LocalSet(curr_ptr));
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(ok));
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(ok));
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(ok));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::Else);
      // Branch 4 & 5: Heterogeneous Tuple & Nominal Enum
      self.emit_contains_in_tuple_and_enum_branches(desc, curr_ptr, ok, Some(hop_is_num), Some(hop_f64), None, Some(is_last));
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(hop_i));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(hop_i));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(path_ptr));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(root_ptr));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(ok));
    Ok(())
  }

  pub(super) fn emit_map_contains(&mut self, map_expr: &PerceusExpr, key_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let key_eff = self.effective_type(key_expr);
    let raw_k = extract_map_kv_types(map_eff.as_ref())
      .map(|(k, _)| k)
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let merged_k = merge_type_evidence(&raw_k, &key_eff);
    let k_val_ty = wasm_val_type(merged_k.as_ref());
    let k_is_heap = effective_ownership(key_expr.ownership, merged_k.as_ref()).is_heap_managed();

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    self.emit_expr(key_expr)?;
    let k_tmp = self.alloc_local(k_val_ty);
    self.emit(Instruction::LocalSet(k_tmp));

    self.emit_map_find_index_with_depth(map_tmp, k_tmp, merged_k.as_ref(), 0)?;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(res_tmp));

    if k_is_heap {
      self.emit(Instruction::LocalGet(k_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  pub(super) fn emit_map_get_optional(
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
    let k_is_heap = effective_ownership(key_expr.ownership, merged_k.as_ref()).is_heap_managed();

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

    self.emit_expr(key_expr)?;
    let k_tmp = self.alloc_local(k_val_ty);
    self.emit(Instruction::LocalSet(k_tmp));

    let idx_tmp = self.alloc_local(ValType::I32);
    self.emit_map_find_index_with_depth(map_tmp, k_tmp, merged_k.as_ref(), 0)?;
    self.emit(Instruction::LocalTee(idx_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      if k_is_heap {
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      let val_tmp = self.alloc_local(val_val_ty);
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(24, val_val_ty);
      self.emit(Instruction::LocalSet(val_tmp));

      if val_own.is_heap_managed() {
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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

  pub(super) fn emit_map_tag_get_optional(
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

    let idx_tmp = self.alloc_local(ValType::I32);
    self.emit_map_find_index_with_depth(map_tmp, k_tmp, &CalcitTypeAnnotation::Tag, 0)?;
    self.emit(Instruction::LocalTee(idx_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let val_tmp = self.alloc_local(val_val_ty);
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(24, val_val_ty);
      self.emit(Instruction::LocalSet(val_tmp));

      if val_own.is_heap_managed() {
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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

  pub(crate) fn emit_local_to_str(
    &mut self,
    val_local: u32,
    ty: &CalcitTypeAnnotation,
    tag_with_colon: bool,
    allow_nil_and_unit: bool,
  ) -> Result<u32, PerceusCodegenError> {
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.emit_local_to_str(val_local, expanded.as_ref(), tag_with_colon, allow_nil_and_unit);
    }
    if let CalcitTypeAnnotation::TypeSlot(slot) = ty
      && let Some(resolved) = resolve_type_slot(slot.as_ref())
    {
      return self.emit_local_to_str(val_local, resolved.as_ref(), tag_with_colon, allow_nil_and_unit);
    }

    match ty {
      CalcitTypeAnnotation::String => Ok(val_local),
      CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_) => {
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::Call(FN_F64_TO_STR));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Bool => {
        let (t_addr, t_len) = self.registry.lookup_string(b"true");
        let (f_addr, f_len) = self.registry.lookup_string(b"false");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(t_addr));
        self.emit(Instruction::I32Const(t_len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(f_addr));
        self.emit(Instruction::I32Const(f_len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Tag => {
        let out = self.alloc_local(ValType::I32);
        let mut open_ifs = 0usize;
        for (name, &id) in &self.registry.tag_ids {
          let rendered = if tag_with_colon { format!(":{name}") } else { name.clone() };
          let (addr, len) = self.registry.lookup_string(rendered.as_bytes());
          self.emit(Instruction::LocalGet(val_local));
          self.emit(Instruction::I32Const(id));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Result(ValType::I32)));
          self.block_depth += 1;
          open_ifs += 1;
          self.emit(Instruction::I32Const(addr));
          self.emit(Instruction::I32Const(len));
          self.emit(Instruction::Call(FN_STR_FROM_RODATA));
          self.emit(Instruction::Else);
        }
        let (e_addr, e_len) = self.registry.lookup_string(b"");
        self.emit(Instruction::I32Const(e_addr));
        self.emit(Instruction::I32Const(e_len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        for _ in 0..open_ifs {
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Fn(_) | CalcitTypeAnnotation::DynFn => {
        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::Call(FN_RC_DROP));
        let (addr, len) = self.registry.lookup_string(b"(&fn)");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Nil if allow_nil_and_unit => {
        let (addr, len) = self.registry.lookup_string(b"");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Unit if allow_nil_and_unit => {
        let (addr, len) = self.registry.lookup_string(b"&unit");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Buffer => self.emit_format_buffer_to_str(val_local),
      CalcitTypeAnnotation::BufList => self.emit_format_buf_list_to_str(val_local),
      CalcitTypeAnnotation::DynTrait(trait_def) => {
        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::Call(FN_RC_DROP));
        let text = format!("(&dyn {})", trait_def.name);
        let (addr, len) = self.registry.lookup_string(text.as_bytes());
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Any => {
        self.emit(Instruction::LocalGet(val_local));
        self.emit(Instruction::Call(FN_RC_DROP));
        let (addr, len) = self.registry.lookup_string(b"(&any-box)");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::EnumDef(_) | CalcitTypeAnnotation::StructDef(_) => {
        let (addr, len) = self.registry.lookup_string(b"");
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      CalcitTypeAnnotation::Never => {
        let out = self.alloc_local(ValType::I32);
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(out));
        Ok(out)
      }
      _ => {
        if allow_nil_and_unit && let Some(out) = crate::perceus_codecs::try_emit_local_compound_to_str(self, val_local, ty)? {
          return Ok(out);
        }
        Err(PerceusCodegenError::new(
          self.owner,
          format!("cannot format type `{ty:?}` to string in Perceus RC WASM backend"),
        ))
      }
    }
  }

  pub(super) fn emit_str_is_blank(&mut self, expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));
    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));
    let pos = self.alloc_local(ValType::I32);
    let step = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(pos));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(pos));
      self.emit(Instruction::LocalGet(s_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));
      self.emit_utf8_ws_len_at(s_tmp, pos, s_len);
      self.emit(Instruction::LocalTee(step));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::BrIf(1));
      self.emit(Instruction::LocalGet(pos));
      self.emit(Instruction::LocalGet(step));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(pos));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(pos));
    self.emit(Instruction::LocalGet(s_len));
    self.emit(Instruction::I32GeU);
    Ok(())
  }

  pub(super) fn emit_str_strip_affix(
    &mut self,
    s_expr: &PerceusExpr,
    piece_expr: &PerceusExpr,
    is_suffix: bool,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_ptr));
    self.emit_expr(piece_expr)?;
    let p_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_ptr));

    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));

    let p_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(p_ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(p_len));

    self.emit(Instruction::LocalGet(p_len));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::LocalGet(p_len));
    self.emit(Instruction::LocalGet(s_len));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(p_ptr));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(s_ptr));
    }
    self.emit(Instruction::Else);
    {
      let base_off = self.alloc_local(ValType::I32);
      let idx = self.alloc_local(ValType::I32);
      let matched = self.alloc_local(ValType::I32);
      if is_suffix {
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(base_off));
      } else {
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(base_off));
      }
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(idx));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(matched));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::LocalGet(base_off));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));

        self.emit(Instruction::LocalGet(p_ptr));
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));

        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(matched));
        self.emit(Instruction::Br(2));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(idx));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(matched));
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        let rem_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(rem_len));
        let dst = self.emit_alloc_bytes_of_len(rem_len, DESC_STRING);
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        if !is_suffix {
          self.emit(Instruction::LocalGet(p_len));
          self.emit(Instruction::I32Add);
        }
        self.emit(Instruction::LocalGet(rem_len));
        self.emit(Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 });
        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(p_ptr));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(dst));
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(p_ptr));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(s_ptr));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_format_buf_list_to_str(&mut self, buf_list_local: u32) -> Result<u32, PerceusCodegenError> {
    let len_loc = self.alloc_local(ValType::I32);
    let out = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(buf_list_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_loc));
    self.emit(Instruction::LocalGet(buf_list_local));
    self.emit(Instruction::Call(FN_RC_DROP));
    let (p_addr, p_len) = self.registry.lookup_string(b"(&buf-list count=");
    self.emit(Instruction::I32Const(p_addr));
    self.emit(Instruction::I32Const(p_len));
    self.emit(Instruction::Call(FN_STR_FROM_RODATA));
    self.emit(Instruction::LocalGet(len_loc));
    self.emit(Instruction::F64ConvertI32U);
    self.emit(Instruction::Call(FN_F64_TO_STR));
    self.emit(Instruction::Call(FN_STR_CONCAT));
    let (s_addr, s_len) = self.registry.lookup_string(b")");
    self.emit(Instruction::I32Const(s_addr));
    self.emit(Instruction::I32Const(s_len));
    self.emit(Instruction::Call(FN_STR_FROM_RODATA));
    self.emit(Instruction::Call(FN_STR_CONCAT));
    self.emit(Instruction::LocalSet(out));
    Ok(out)
  }

  pub(super) fn emit_format_buffer_to_str(&mut self, buf_local: u32) -> Result<u32, PerceusCodegenError> {
    let len_loc = self.alloc_local(ValType::I32);
    let out = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(buf_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(len_loc));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(buf_local));
      self.emit(Instruction::Call(FN_RC_DROP));
      let (addr, len) = self.registry.lookup_string(b"(&buffer)");
      self.emit(Instruction::I32Const(addr));
      self.emit(Instruction::I32Const(len));
      self.emit(Instruction::Call(FN_STR_FROM_RODATA));
    }
    self.emit(Instruction::Else);
    {
      let shown = self.alloc_local(ValType::I32);
      let d_cnt = self.alloc_local(ValType::I32);
      let rem = self.alloc_local(ValType::I32);
      let total_len = self.alloc_local(ValType::I32);
      let i_loc = self.alloc_local(ValType::I32);
      let byte_val = self.alloc_local(ValType::I32);
      let nib = self.alloc_local(ValType::I32);
      let dst_pos = self.alloc_local(ValType::I32);

      self.emit(Instruction::LocalGet(len_loc));
      self.emit(Instruction::I32Const(8));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::I32Const(8));
        self.emit(Instruction::LocalSet(shown));
        self.emit(Instruction::LocalGet(len_loc));
        self.emit(Instruction::I32Const(8));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalTee(rem));
        self.emit(Instruction::LocalSet(byte_val));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(d_cnt));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(d_cnt));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(d_cnt));
          self.emit(Instruction::LocalGet(byte_val));
          self.emit(Instruction::I32Const(10));
          self.emit(Instruction::I32DivU);
          self.emit(Instruction::LocalTee(byte_val));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32GtU);
          self.emit(Instruction::BrIf(0));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
        // "(&buffer" (8) + 8*3 (24) + " ..+" (4) + d_cnt + ")" (1) = 37 + d_cnt
        self.emit(Instruction::I32Const(37));
        self.emit(Instruction::LocalGet(d_cnt));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(total_len));
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(len_loc));
        self.emit(Instruction::LocalSet(shown));
        // "(&buffer" (8) + 3 * len + ")" (1) = 9 + 3 * len
        self.emit(Instruction::LocalGet(len_loc));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Mul);
        self.emit(Instruction::I32Const(9));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(total_len));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let dst = self.emit_alloc_bytes_of_len(total_len, DESC_STRING);
      // "(&bu" = 0x75622628, "ffer" = 0x72656666 at dst + 12..20
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(0x7562_2628));
      self.emit(Instruction::I32Store(mem_i32(12)));
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(0x7265_6666));
      self.emit(Instruction::I32Store(mem_i32(16)));

      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_loc));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_loc));
        self.emit(Instruction::LocalGet(shown));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(buf_local));
        self.emit(Instruction::LocalGet(i_loc));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
        self.emit(Instruction::LocalSet(byte_val));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(i_loc));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Mul);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalTee(dst_pos));
        self.emit(Instruction::I32Const(b' ' as i32));
        self.emit(Instruction::I32Store8(mem_u8(20)));

        // High nibble
        self.emit(Instruction::LocalGet(dst_pos));
        self.emit(Instruction::LocalGet(byte_val));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32ShrU);
        self.emit(Instruction::LocalTee(nib));
        self.emit(Instruction::I32Const(48));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(nib));
        self.emit(Instruction::I32Const(87));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(nib));
        self.emit(Instruction::I32Const(10));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::Select);
        self.emit(Instruction::I32Store8(mem_u8(21)));

        // Low nibble
        self.emit(Instruction::LocalGet(dst_pos));
        self.emit(Instruction::LocalGet(byte_val));
        self.emit(Instruction::I32Const(15));
        self.emit(Instruction::I32And);
        self.emit(Instruction::LocalTee(nib));
        self.emit(Instruction::I32Const(48));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(nib));
        self.emit(Instruction::I32Const(87));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(nib));
        self.emit(Instruction::I32Const(10));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::Select);
        self.emit(Instruction::I32Store8(mem_u8(22)));

        self.emit(Instruction::LocalGet(i_loc));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_loc));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(len_loc));
      self.emit(Instruction::I32Const(8));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        // " ..+" = 0x2b2e2e20 at dst + 44 (12 + 32)
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::I32Const(0x2b2e_2e20));
        self.emit(Instruction::I32Store(mem_i32(44)));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(d_cnt));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(dst_pos));
        self.emit(Instruction::LocalGet(rem));
        self.emit(Instruction::LocalSet(byte_val));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(dst_pos));
          self.emit(Instruction::LocalGet(byte_val));
          self.emit(Instruction::I32Const(10));
          self.emit(Instruction::I32RemU);
          self.emit(Instruction::I32Const(48));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Store8(mem_u8(48)));
          self.emit(Instruction::LocalGet(dst_pos));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(dst_pos));
          self.emit(Instruction::LocalGet(byte_val));
          self.emit(Instruction::I32Const(10));
          self.emit(Instruction::I32DivU);
          self.emit(Instruction::LocalTee(byte_val));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32GtU);
          self.emit(Instruction::BrIf(0));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(total_len));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Const(b')' as i32));
      self.emit(Instruction::I32Store8(mem_u8(11)));

      self.emit(Instruction::LocalGet(buf_local));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(dst));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    self.emit(Instruction::LocalSet(out));
    Ok(out)
  }

  pub(super) fn emit_str_variadic(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.is_empty() {
      let (addr, len) = self.registry.lookup_string(b"");
      self.emit(Instruction::I32Const(addr));
      self.emit(Instruction::I32Const(len));
      self.emit(Instruction::Call(FN_STR_FROM_RODATA));
      return Ok(());
    }
    let mut evaluated = Vec::with_capacity(args.len());
    for arg in args {
      let eff = self.effective_type(arg);
      let v_ty = wasm_val_type(eff.as_ref());
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated.push((tmp, eff));
    }
    let mut acc_str: Option<u32> = None;
    for (tmp, eff) in evaluated {
      let part = self.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
      acc_str = Some(if let Some(prev) = acc_str {
        let next = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(prev));
        self.emit(Instruction::LocalGet(part));
        self.emit(Instruction::Call(FN_STR_CONCAT));
        self.emit(Instruction::LocalSet(next));
        next
      } else {
        part
      });
    }
    self.emit(Instruction::LocalGet(acc_str.expect("non-empty args")));
    Ok(())
  }

  pub(super) fn emit_str_spaced(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.is_empty() {
      let (addr, len) = self.registry.lookup_string(b"");
      self.emit(Instruction::I32Const(addr));
      self.emit(Instruction::I32Const(len));
      self.emit(Instruction::Call(FN_STR_FROM_RODATA));
      return Ok(());
    }
    let mut evaluated = Vec::with_capacity(args.len());
    for arg in args {
      let eff = self.effective_type(arg);
      let v_ty = wasm_val_type(eff.as_ref());
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(v_ty);
      self.emit(Instruction::LocalSet(tmp));
      evaluated.push((tmp, eff));
    }
    let mut acc_str: Option<u32> = None;
    let (sp_addr, sp_len) = self.registry.lookup_string(b" ");
    for (tmp, eff) in evaluated {
      if matches!(eff.as_ref(), CalcitTypeAnnotation::Nil) {
        continue;
      }
      let part = self.emit_local_to_str(tmp, eff.as_ref(), true, true)?;
      acc_str = Some(if let Some(prev) = acc_str {
        let sp = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(sp_addr));
        self.emit(Instruction::I32Const(sp_len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        self.emit(Instruction::LocalSet(sp));
        let with_sp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(prev));
        self.emit(Instruction::LocalGet(sp));
        self.emit(Instruction::Call(FN_STR_CONCAT));
        self.emit(Instruction::LocalSet(with_sp));
        let next = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(with_sp));
        self.emit(Instruction::LocalGet(part));
        self.emit(Instruction::Call(FN_STR_CONCAT));
        self.emit(Instruction::LocalSet(next));
        next
      } else {
        part
      });
    }
    if let Some(res) = acc_str {
      self.emit(Instruction::LocalGet(res));
    } else {
      let (addr, len) = self.registry.lookup_string(b"");
      self.emit(Instruction::I32Const(addr));
      self.emit(Instruction::I32Const(len));
      self.emit(Instruction::Call(FN_STR_FROM_RODATA));
    }
    Ok(())
  }

  pub(super) fn emit_internal_str_spaced(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`&str-spaced` expects at least 2 arguments, got {}", args.len()),
      ));
    }
    self.emit_expr(&args[0])?;
    let head_flag = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(head_flag));
    self.emit_str_spaced(&args[1..])?;
    let body = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(body));
    let (sp_addr, sp_len) = self.registry.lookup_string(b" ");
    self.emit(Instruction::LocalGet(head_flag));
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    self.emit(Instruction::LocalGet(body));
    self.emit(Instruction::Else);
    {
      let sp = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(sp_addr));
      self.emit(Instruction::I32Const(sp_len));
      self.emit(Instruction::Call(FN_STR_FROM_RODATA));
      self.emit(Instruction::LocalSet(sp));
      self.emit(Instruction::LocalGet(sp));
      self.emit(Instruction::LocalGet(body));
      self.emit(Instruction::Call(FN_STR_CONCAT));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_alloc_bytes_of_len(&mut self, byte_len_local: u32, desc_id: i32) -> u32 {
    let aligned = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Const(19));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Const(-8));
    self.emit(Instruction::I32And);
    self.emit(Instruction::LocalSet(aligned));

    let dst = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(aligned));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(dst));

    self.emit(Instruction::LocalGet(aligned));
    self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
    self.emit(Instruction::LocalGet(aligned));
    self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(desc_id & 0xFFFF));
    self.emit(Instruction::I32Or);
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Store(mem_i32(8)));
    dst
  }

  pub(super) fn emit_alloc_str_of_len(&mut self, byte_len_local: u32) -> u32 {
    let aligned = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Const(19));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Const(-8));
    self.emit(Instruction::I32And);
    self.emit(Instruction::LocalSet(aligned));

    let dst = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(aligned));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(dst));

    self.emit(Instruction::LocalGet(aligned));
    self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
    self.emit(Instruction::LocalGet(aligned));
    self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(DESC_STRING & 0xFFFF));
    self.emit(Instruction::I32Or);
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Store(mem_i32(8)));
    dst
  }

  pub(super) fn emit_str_copy_range(&mut self, s_local: u32, start_byte: u32, slice_len: u32) -> u32 {
    let dst = self.emit_alloc_str_of_len(slice_len);
    self.emit(Instruction::LocalGet(slice_len));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(s_local));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(start_byte));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(slice_len));
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    dst
  }

  pub(super) fn emit_str_slice(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 || args.len() > 3 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`&str:slice` expects 2 or 3 arguments, got {}", args.len()),
      ));
    }
    self.emit_expr(&args[0])?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(&args[1])?;
    let from_f = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(from_f));

    // Evaluate optional 3rd argument eagerly BEFORE validating `from_f` so argument
    // side-effects run in left-to-right order even when `from_f` is invalid.
    let end_opt_tmp: Option<(u32, bool)> = if args.len() == 3 {
      let arg2_eff = self.effective_type(&args[2]);
      self.emit_expr(&args[2])?;
      if wasm_val_type(arg2_eff.as_ref()) == ValType::I32 {
        let opt_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(opt_ptr));
        Some((opt_ptr, true))
      } else {
        let to_f = self.alloc_local(ValType::F64);
        self.emit(Instruction::LocalSet(to_f));
        Some((to_f, false))
      }
    } else {
      None
    };

    self.emit(Instruction::LocalGet(from_f));
    self.emit(Instruction::LocalGet(from_f));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::LocalGet(from_f));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::LocalGet(from_f));
    self.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;
    self.emit(Instruction::LocalGet(from_f));
    self.emit(Instruction::I32TruncSatF64S);
    let from_char = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(from_char));

    let end_byte = self.alloc_local(ValType::I32);
    if let Some((arg2_local, is_option)) = end_opt_tmp {
      if is_option {
        let arg2_eff = self.effective_type(&args[2]);
        let opt_layout = self.resolve_enum_layout(None, arg2_eff.as_ref(), None)?;
        let some_idx = opt_layout
          .resolve_variant_index(&EdnTag::new("some"), Some(0))
          .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some`"))?;
        self.emit(Instruction::LocalGet(arg2_local));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Const(some_idx as i32));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        {
          let to_f = self.alloc_local(ValType::F64);
          self.emit(Instruction::LocalGet(arg2_local));
          self.emit(Instruction::F64Load(mem_f64(EnumLayout::payload_offset(0))));
          self.emit(Instruction::LocalSet(to_f));
          self.emit(Instruction::LocalGet(arg2_local));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::LocalGet(to_f));
          self.emit(Instruction::LocalGet(to_f));
          self.emit(Instruction::F64Trunc);
          self.emit(Instruction::F64Ne);
          self.emit(Instruction::LocalGet(to_f));
          self.emit(Instruction::F64Const(Ieee64::from(0.0)));
          self.emit(Instruction::F64Lt);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(to_f));
          self.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
          self.emit(Instruction::F64Eq);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::Unreachable);
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::LocalGet(to_f));
          self.emit(Instruction::I32TruncSatF64S);
          self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
        }
        self.emit(Instruction::Else);
        {
          self.emit(Instruction::LocalGet(arg2_local));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::LocalSet(end_byte));
      } else {
        let to_f = arg2_local;
        self.emit(Instruction::LocalGet(to_f));
        self.emit(Instruction::LocalGet(to_f));
        self.emit(Instruction::F64Trunc);
        self.emit(Instruction::F64Ne);
        self.emit(Instruction::LocalGet(to_f));
        self.emit(Instruction::F64Const(Ieee64::from(0.0)));
        self.emit(Instruction::F64Lt);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::LocalGet(to_f));
        self.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
        self.emit(Instruction::F64Eq);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::LocalGet(to_f));
        self.emit(Instruction::I32TruncSatF64S);
        let to_char = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(to_char));
        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(to_char));
        self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
        self.emit(Instruction::LocalSet(end_byte));
      }
    } else {
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(end_byte));
    }

    let start_byte = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::LocalGet(from_char));
    self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
    self.emit(Instruction::LocalSet(start_byte));

    let slice_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(end_byte));
    self.emit(Instruction::LocalGet(start_byte));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalGet(end_byte));
    self.emit(Instruction::LocalGet(start_byte));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalSet(slice_len));

    let dst = self.emit_str_copy_range(s_tmp, start_byte, slice_len);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(super) fn emit_str_rest(&mut self, s_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    let start_byte = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
    self.emit(Instruction::LocalSet(start_byte));

    let slice_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalGet(start_byte));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::LocalSet(slice_len));

    let dst = self.emit_str_copy_range(s_tmp, start_byte, slice_len);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(super) fn emit_str_last(&mut self, expr_ty: &CalcitTypeAnnotation, s_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_str_nth_impl(expr_ty, s_expr, None, true)
  }

  pub(super) fn emit_str_nth_or_first(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    s_expr: &PerceusExpr,
    idx_expr: Option<&PerceusExpr>,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_str_nth_impl(expr_ty, s_expr, idx_expr, false)
  }

  pub(super) fn emit_str_nth_impl(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    s_expr: &PerceusExpr,
    idx_expr: Option<&PerceusExpr>,
    is_last: bool,
  ) -> Result<(), PerceusCodegenError> {
    let fallback_opt = CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::String)]),
    );
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some` variant"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none` variant"))?;

    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    let idx_tmp = self.alloc_local(ValType::I32);
    if let Some(ie) = idx_expr {
      self.emit_expr(ie)?;
      let f_tmp = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalTee(f_tmp));
      self.emit(Instruction::LocalGet(f_tmp));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Ne);
      self.emit(Instruction::LocalGet(f_tmp));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32Or);
      self.emit(Instruction::LocalGet(f_tmp));
      self.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::I32Or);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;
      self.emit(Instruction::LocalGet(f_tmp));
      self.emit(Instruction::I32TruncSatF64S);
      self.emit(Instruction::LocalSet(idx_tmp));
    } else if is_last {
      // `FN_STR_CHAR_COUNT` consumes its string argument; dup so `s_tmp` stays live for slicing and final drop.
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
      self.emit(Instruction::I32TruncSatF64S);
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(idx_tmp));
    } else {
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(idx_tmp));
    }

    let b0 = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
      self.emit(Instruction::LocalTee(b0));
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32LtU);
    }
    self.emit(Instruction::Else);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let ch_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(ch_len));

      let ch_ptr = self.emit_str_copy_range(s_tmp, b0, ch_len);
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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
      self.emit(Instruction::LocalGet(ch_ptr));
      self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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

  pub(super) fn emit_str_contains_index(&mut self, s_expr: &PerceusExpr, idx_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
    let len_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(len_f64));

    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalTee(idx_f64));
    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(idx_f64));
    self.emit(Instruction::LocalGet(len_f64));
    self.emit(Instruction::F64Lt);
    Ok(())
  }

  /// Borrowed UTF-8 byte search of `pat_local` in `s_local` starting at `from_local`.
  /// Pushes matching byte index (`>= 0`) or `-1`.
  pub(super) fn emit_str_find_byte_offset_from(&mut self, s_local: u32, pat_local: u32, from_local: u32) -> u32 {
    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));

    let p_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(pat_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(p_len));

    let found = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(-1));
    self.emit(Instruction::LocalSet(found));

    self.emit(Instruction::LocalGet(p_len));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(from_local));
      self.emit(Instruction::LocalGet(s_len));
      self.emit(Instruction::I32LeU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(from_local));
      self.emit(Instruction::LocalSet(found));
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(p_len));
      self.emit(Instruction::LocalGet(s_len));
      self.emit(Instruction::I32LeU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        let limit = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(limit));

        let pos = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(from_local));
        self.emit(Instruction::LocalSet(pos));

        let j = self.alloc_local(ValType::I32);
        let ok = self.alloc_local(ValType::I32);

        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(pos));
          self.emit(Instruction::LocalGet(limit));
          self.emit(Instruction::I32GtU);
          self.emit(Instruction::BrIf(1));

          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(j));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(ok));

          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(j));
            self.emit(Instruction::LocalGet(p_len));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            self.emit(Instruction::LocalGet(s_local));
            self.emit(Instruction::LocalGet(pos));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalGet(j));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Load8U(mem_u8(12)));

            self.emit(Instruction::LocalGet(pat_local));
            self.emit(Instruction::LocalGet(j));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Load8U(mem_u8(12)));

            self.emit(Instruction::I32Ne);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::LocalSet(ok));
            self.emit(Instruction::Br(2));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit(Instruction::LocalGet(j));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(j));
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(ok));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(pos));
          self.emit(Instruction::LocalSet(found));
          self.emit(Instruction::Br(2));
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit(Instruction::LocalGet(pos));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(pos));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    found
  }

  pub(super) fn emit_str_includes(&mut self, s_expr: &PerceusExpr, pat_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(pat_expr)?;
    let p_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_tmp));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let found = self.emit_str_find_byte_offset_from(s_tmp, p_tmp, zero);

    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(p_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));

    self.emit(Instruction::LocalGet(found));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    Ok(())
  }

  pub(super) fn emit_str_affix(
    &mut self,
    s_expr: &PerceusExpr,
    pat_expr: &PerceusExpr,
    suffix: bool,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(pat_expr)?;
    let p_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_tmp));

    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));

    let p_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(p_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(p_len));

    let ok = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(ok));

    self.emit(Instruction::LocalGet(p_len));
    self.emit(Instruction::LocalGet(s_len));
    self.emit(Instruction::I32LeU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      let start = self.alloc_local(ValType::I32);
      if suffix {
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Sub);
      } else {
        self.emit(Instruction::I32Const(0));
      }
      self.emit(Instruction::LocalSet(start));

      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(ok));

      let j = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(j));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(j));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(j));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));

        self.emit(Instruction::LocalGet(p_tmp));
        self.emit(Instruction::LocalGet(j));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));

        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(ok));
        self.emit(Instruction::Br(2));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(j));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(j));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(p_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(ok));
    Ok(())
  }

  pub(super) fn emit_str_find_index(&mut self, s_expr: &PerceusExpr, pat_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(pat_expr)?;
    let p_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_tmp));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let byte_off = self.emit_str_find_byte_offset_from(s_tmp, p_tmp, zero);

    self.emit(Instruction::LocalGet(byte_off));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32LtS);
    self.emit(Instruction::If(BlockType::Result(ValType::F64)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(p_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::F64Const(Ieee64::from(-1.0)));
    }
    self.emit(Instruction::Else);
    {
      // Count UTF-8 leading bytes in s_tmp[0..byte_off]
      let i_tmp = self.alloc_local(ValType::I32);
      let chars = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(chars));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(byte_off));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
        self.emit(Instruction::I32Const(0xC0));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Const(0x80));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::LocalGet(chars));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(chars));

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(p_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(chars));
      self.emit(Instruction::F64ConvertI32U);
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_alloc_uninit_string(&mut self, byte_len_local: u32) -> u32 {
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Const(i32::MAX - 20));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let total_bytes = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Const(12 + 7));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Const(-8));
    self.emit(Instruction::I32And);
    self.emit(Instruction::LocalTee(total_bytes));
    self.emit(Instruction::I32Const(MIN_ALLOC_BYTES));
    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::I32Const(MIN_ALLOC_BYTES));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalTee(total_bytes));

    let dst = self.alloc_local(ValType::I32);
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(dst));

    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(DESC_STRING));
    self.emit(Instruction::I32Or);
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Store(mem_i32(8)));
    dst
  }

  pub(super) fn emit_str_replace(
    &mut self,
    s_expr: &PerceusExpr,
    pat_expr: &PerceusExpr,
    rep_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    self.emit_expr(pat_expr)?;
    let p_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(p_tmp));

    self.emit_expr(rep_expr)?;
    let r_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(r_tmp));

    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));

    let p_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(p_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(p_len));

    let r_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(r_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(r_len));

    let result = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(p_len));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      // Empty pattern: interleave `r_tmp` around every UTF-8 scalar in a single pre-sized buffer.
      let char_count = self.alloc_local(ValType::I32);
      let b_off = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(char_count));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(b_off));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
        self.emit(Instruction::I32Const(0xC0));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Const(0x80));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::LocalGet(char_count));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(char_count));

        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(b_off));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      let out_len_i64 = self.alloc_local(ValType::I64);
      self.emit(Instruction::LocalGet(s_len));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::LocalGet(char_count));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64Const(1));
      self.emit(Instruction::I64Add);
      self.emit(Instruction::LocalGet(r_len));
      self.emit(Instruction::I64ExtendI32U);
      self.emit(Instruction::I64Mul);
      self.emit(Instruction::I64Add);
      self.emit(Instruction::LocalTee(out_len_i64));
      self.emit(Instruction::I64Const((i32::MAX - 20) as i64));
      self.emit(Instruction::I64GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let out_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(out_len_i64));
      self.emit(Instruction::I32WrapI64);
      self.emit(Instruction::LocalSet(out_len));

      let dst = self.emit_alloc_uninit_string(out_len);
      let write_pos = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(r_tmp));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(r_len));
      self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
      self.emit(Instruction::LocalGet(r_len));
      self.emit(Instruction::LocalSet(write_pos));

      let b0 = self.alloc_local(ValType::I32);
      let step = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(b_off));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(12)));
        self.emit(Instruction::LocalTee(b0));
        self.emit(Instruction::I32Const(0x80));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::Else);
        self.emit(Instruction::LocalGet(b0));
        self.emit(Instruction::I32Const(0xE0));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::Else);
        self.emit(Instruction::LocalGet(b0));
        self.emit(Instruction::I32Const(0xF0));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::LocalSet(step));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(write_pos));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(step));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

        self.emit(Instruction::LocalGet(write_pos));
        self.emit(Instruction::LocalGet(step));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(write_pos));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(write_pos));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(r_len));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

        self.emit(Instruction::LocalGet(write_pos));
        self.emit(Instruction::LocalGet(r_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(write_pos));

        self.emit(Instruction::LocalGet(b_off));
        self.emit(Instruction::LocalGet(step));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(b_off));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalSet(result));
    }
    self.emit(Instruction::Else);
    {
      // Pass 1: count non-overlapping matches of `p_tmp` in `s_tmp`.
      let match_count = self.alloc_local(ValType::I32);
      let cur = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(match_count));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(cur));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        let hit = self.emit_str_find_byte_offset_from(s_tmp, p_tmp, cur);
        self.emit(Instruction::LocalGet(hit));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::I32LtS);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(match_count));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(match_count));

        self.emit(Instruction::LocalGet(hit));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(cur));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(match_count));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        // Zero matches: return owned `s_tmp` directly with zero allocations.
        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::LocalSet(result));
      }
      self.emit(Instruction::Else);
      {
        // Pass 2: allocate single exact-sized output buffer and copy chunks linearly.
        let out_len_i64 = self.alloc_local(ValType::I64);
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::LocalGet(match_count));
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::LocalGet(r_len));
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::I64Sub);
        self.emit(Instruction::I64Mul);
        self.emit(Instruction::I64Add);
        self.emit(Instruction::LocalTee(out_len_i64));
        self.emit(Instruction::I64Const((i32::MAX - 20) as i64));
        self.emit(Instruction::I64GtU);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.block_depth -= 1;

        let out_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(out_len_i64));
        self.emit(Instruction::I32WrapI64);
        self.emit(Instruction::LocalSet(out_len));

        let dst = self.emit_alloc_uninit_string(out_len);
        let write_pos = self.alloc_local(ValType::I32);
        let chunk_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(cur));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(write_pos));

        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          let hit = self.emit_str_find_byte_offset_from(s_tmp, p_tmp, cur);
          self.emit(Instruction::LocalGet(hit));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32LtS);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          {
            self.emit(Instruction::LocalGet(s_len));
            self.emit(Instruction::LocalGet(cur));
            self.emit(Instruction::I32Sub);
            self.emit(Instruction::LocalSet(chunk_len));

            self.emit(Instruction::LocalGet(dst));
            self.emit(Instruction::LocalGet(write_pos));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Const(12));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalGet(s_tmp));
            self.emit(Instruction::LocalGet(cur));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Const(12));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalGet(chunk_len));
            self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
            self.emit(Instruction::Br(2));
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit(Instruction::LocalGet(hit));
          self.emit(Instruction::LocalGet(cur));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(chunk_len));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(write_pos));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::LocalGet(cur));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(chunk_len));
          self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

          self.emit(Instruction::LocalGet(write_pos));
          self.emit(Instruction::LocalGet(chunk_len));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(write_pos));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(write_pos));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(r_tmp));
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(r_len));
          self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

          self.emit(Instruction::LocalGet(write_pos));
          self.emit(Instruction::LocalGet(r_len));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(write_pos));

          self.emit(Instruction::LocalGet(hit));
          self.emit(Instruction::LocalGet(p_len));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(cur));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit(Instruction::LocalGet(s_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalSet(result));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(p_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(r_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(result));
    Ok(())
  }

  /// Pushes the UTF-8 byte length (`1`, `2`, `3`, or `0` if non-whitespace) of the Unicode
  /// `White_Space` codepoint starting at `s_local + 12 + pos_local` (bounded by `end_local`).
  pub(super) fn emit_utf8_ws_len_at(&mut self, s_local: u32, pos_local: u32, end_local: u32) {
    let b0 = self.alloc_local(ValType::I32);
    let b1 = self.alloc_local(ValType::I32);
    let b2 = self.alloc_local(ValType::I32);

    self.emit(Instruction::LocalGet(s_local));
    self.emit(Instruction::LocalGet(pos_local));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Load8U(mem_u8(12)));
    self.emit(Instruction::LocalTee(b0));
    self.emit(Instruction::I32Const(0x80));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      // ASCII whitespace: ' ' (0x20) or '\t'..='\r' (0x09..=0x0D) -> 1 byte, else 0
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Const(0x20));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Const(0x09));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::I32Const(5));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::I32Or);
    }
    self.emit(Instruction::Else);
    {
      // 2-byte UTF-8 whitespace: U+0085 (C2 85) or U+00A0 (C2 A0)
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Const(0xC2));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::LocalGet(pos_local));
      self.emit(Instruction::I32Const(2));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(end_local));
      self.emit(Instruction::I32LeU);
      self.emit(Instruction::I32And);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(s_local));
        self.emit(Instruction::LocalGet(pos_local));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(13)));
        self.emit(Instruction::LocalSet(b1));

        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalGet(b1));
        self.emit(Instruction::I32Const(0x85));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::LocalGet(b1));
        self.emit(Instruction::I32Const(0xA0));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::Select);
      }
      self.emit(Instruction::Else);
      {
        // 3-byte UTF-8 whitespace:
        // U+1680 (E1 9A 80), U+2000..=U+200A / U+2028 / U+2029 / U+202F (E2 80 xx),
        // U+205F (E2 81 9F), U+3000 (E3 80 80)
        self.emit(Instruction::LocalGet(pos_local));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(end_local));
        self.emit(Instruction::I32LeU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(s_local));
          self.emit(Instruction::LocalGet(pos_local));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(13)));
          self.emit(Instruction::LocalSet(b1));

          self.emit(Instruction::LocalGet(s_local));
          self.emit(Instruction::LocalGet(pos_local));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(14)));
          self.emit(Instruction::LocalSet(b2));

          // E1 9A 80
          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0xE1));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(b1));
          self.emit(Instruction::I32Const(0x9A));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);

          // E2 80 (80..=8A | A8 | A9 | AF)
          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0xE2));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(b1));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::I32Const(11));
          self.emit(Instruction::I32LtU);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0xA8));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0xA9));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0xAF));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);

          // E2 81 9F
          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0xE2));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(b1));
          self.emit(Instruction::I32Const(0x81));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0x9F));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);

          // E3 80 80
          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0xE3));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(b1));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalGet(b2));
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);

          let is_ws3 = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(is_ws3));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalGet(is_ws3));
          self.emit(Instruction::Select);
        }
        self.emit(Instruction::Else);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
  }

  pub(super) fn emit_str_trim(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    if args.is_empty() || args.len() > 2 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`trim` expects 1 or 2 arguments, got {}", args.len()),
      ));
    }
    self.emit_expr(&args[0])?;
    let s_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_tmp));

    let pat_tmp = if args.len() == 2 {
      self.emit_expr(&args[1])?;
      let p = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(p));
      Some(p)
    } else {
      None
    };

    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));

    let start = self.alloc_local(ValType::I32);
    let end = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(start));
    self.emit(Instruction::LocalGet(s_len));
    self.emit(Instruction::LocalSet(end));

    if let Some(p_tmp) = pat_tmp {
      let p_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(p_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(p_len));

      let j = self.alloc_local(ValType::I32);
      let m_ok = self.alloc_local(ValType::I32);

      // Trim leading matches of `p_tmp`
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32GtU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(j));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::LocalSet(m_ok));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::LocalGet(p_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::LocalGet(start));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(12)));
          self.emit(Instruction::LocalGet(p_tmp));
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(12)));
          self.emit(Instruction::I32Ne);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(m_ok));
          self.emit(Instruction::Br(2));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(j));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit(Instruction::LocalGet(m_ok));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(start));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      // Trim trailing matches of `p_tmp`
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32GtU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(j));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::LocalSet(m_ok));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::LocalGet(p_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::LocalGet(end));
          self.emit(Instruction::LocalGet(p_len));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(12)));
          self.emit(Instruction::LocalGet(p_tmp));
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(12)));
          self.emit(Instruction::I32Ne);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(m_ok));
          self.emit(Instruction::Br(2));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(j));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit(Instruction::LocalGet(m_ok));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::LocalGet(p_len));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(end));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(p_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      let step_tmp = self.alloc_local(ValType::I32);
      let cp_start = self.alloc_local(ValType::I32);

      // Trim leading ASCII & Unicode White_Space scalar values
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));
        self.emit_utf8_ws_len_at(s_tmp, start, end);
        self.emit(Instruction::LocalTee(step_tmp));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::LocalGet(step_tmp));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(start));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      // Trim trailing ASCII & Unicode White_Space scalar values
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::LocalGet(start));
        self.emit(Instruction::I32LeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(cp_start));

        // Walk back across UTF-8 continuation bytes (`(b & 0xC0) == 0x80`)
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(cp_start));
          self.emit(Instruction::LocalGet(start));
          self.emit(Instruction::I32LeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(s_tmp));
          self.emit(Instruction::LocalGet(cp_start));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load8U(mem_u8(12)));
          self.emit(Instruction::I32Const(0xC0));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Ne);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(cp_start));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(cp_start));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit_utf8_ws_len_at(s_tmp, cp_start, end);
        self.emit(Instruction::LocalTee(step_tmp));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(cp_start));
        self.emit(Instruction::LocalGet(step_tmp));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(end));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(cp_start));
        self.emit(Instruction::LocalSet(end));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }

    let out_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(end));
    self.emit(Instruction::LocalGet(start));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::LocalSet(out_len));

    let dst = self.emit_str_copy_range(s_tmp, start, out_len);
    self.emit(Instruction::LocalGet(s_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(super) fn emit_str_compare(&mut self, a_expr: &PerceusExpr, b_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(a_expr)?;
    let a_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(a_tmp));

    self.emit_expr(b_expr)?;
    let b_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(b_tmp));

    let a_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(a_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(a_len));

    let b_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(b_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(b_len));

    let min_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(a_len));
    self.emit(Instruction::LocalGet(b_len));
    self.emit(Instruction::LocalGet(a_len));
    self.emit(Instruction::LocalGet(b_len));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::LocalSet(min_len));

    let cmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(cmp));

    let i_tmp = self.alloc_local(ValType::I32);
    let ba = self.alloc_local(ValType::I32);
    let bb = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(min_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(a_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::LocalSet(ba));

      self.emit(Instruction::LocalGet(b_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::LocalSet(bb));

      self.emit(Instruction::LocalGet(ba));
      self.emit(Instruction::LocalGet(bb));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(-1));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalGet(ba));
      self.emit(Instruction::LocalGet(bb));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::Select);
      self.emit(Instruction::LocalSet(cmp));
      self.emit(Instruction::Br(2));
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(cmp));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(a_len));
      self.emit(Instruction::LocalGet(b_len));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(-1));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalGet(a_len));
      self.emit(Instruction::LocalGet(b_len));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::Select);
      self.emit(Instruction::LocalSet(cmp));
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(a_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(b_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(cmp));
    self.emit(Instruction::F64ConvertI32S);
    Ok(())
  }

  pub(crate) fn emit_alloc_list_of_len(&mut self, len_local: u32, desc_id: i32) -> u32 {
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Const((i32::MAX - 16) >> 3));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let total_bytes = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Const(3));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalTee(total_bytes));

    let dst = self.alloc_local(ValType::I32);
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(dst));

    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(desc_id & 0xFFFF));
    self.emit(Instruction::I32Or);
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Store(mem_i32(12)));
    dst
  }

  pub(super) fn emit_alloc_map_of_len(&mut self, len_local: u32, desc_id: i32) -> u32 {
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Const((i32::MAX - 16) >> 4));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let total_bytes = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Const(4));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalTee(total_bytes));

    let dst = self.alloc_local(ValType::I32);
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(dst));

    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(desc_id & 0xFFFF));
    self.emit(Instruction::I32Or);
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Store(mem_i32(12)));
    dst
  }

  /// Validates `idx_f64 >= 0.0 && idx_f64 == trunc(idx_f64) && idx_f64 < f64(len_local)`
  /// (trapping on negative, fractional, NaN, or out-of-bounds indices, matching `&list:nth`),
  /// then converts `idx_f64` to a `u32` local.
  pub(super) fn emit_checked_list_index(&mut self, idx_f64_local: u32, len_local: u32) -> u32 {
    self.emit(Instruction::LocalGet(idx_f64_local));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);

    self.emit(Instruction::LocalGet(idx_f64_local));
    self.emit(Instruction::LocalGet(idx_f64_local));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(idx_f64_local));
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::F64ConvertI32U);
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32And);

    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let idx_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(idx_f64_local));
    self.emit(Instruction::I32TruncF64U);
    self.emit(Instruction::LocalSet(idx_tmp));
    idx_tmp
  }

  pub(super) fn emit_list_assoc(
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

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(idx_f64));

    self.emit_expr(val_expr)?;
    let val_tmp = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalSet(val_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let idx_tmp = self.emit_checked_list_index(idx_f64, len_tmp);

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(0)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      if elem_is_heap {
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(idx_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load(mem_i32(16)));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit_store_slot(16, elem_val_ty);

      self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));

      self.emit(Instruction::LocalGet(xs_tmp));
    }
    self.emit(Instruction::Else);
    {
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
          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::Call(FN_RC_DUP));
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
      }

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit_store_slot(16, elem_val_ty);

      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(dst));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_list_dissoc(&mut self, xs_expr: &PerceusExpr, idx_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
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

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let idx_tmp = self.emit_checked_list_index(idx_f64, len_tmp);

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::LocalGet(idx_tmp));
    self.emit(Instruction::I32Const(desc_id));
    self.emit(Instruction::Call(FN_SET_REMOVE_AT));
    Ok(())
  }

  pub(super) fn emit_list_slice(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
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

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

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
          self.emit(Instruction::LocalGet(opt_ptr));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::LocalGet(v));
        }
        self.emit(Instruction::Else);
        {
          self.emit(Instruction::LocalGet(opt_ptr));
          self.emit(Instruction::Call(FN_RC_DROP));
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
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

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

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::Call(FN_RC_DUP));

          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
      }
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(super) fn emit_list_concat(&mut self, expr_ty: &CalcitTypeAnnotation, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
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

            self.emit(Instruction::LocalGet(lt));
            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(3));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Load(mem_i32(16)));
            self.emit(Instruction::Call(FN_RC_DUP));

            self.emit(Instruction::LocalGet(i_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(i_tmp));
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

      self.emit(Instruction::LocalGet(lt));
      self.emit(Instruction::Call(FN_RC_DROP));
    }

    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(super) fn emit_list_reverse(&mut self, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let elem_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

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

          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::LocalGet(lo));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalTee(lo_addr));
          self.emit_load_slot(16, elem_val_ty);
          self.emit(Instruction::LocalSet(lo_val));

          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::LocalGet(hi));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalTee(hi_addr));
          self.emit_load_slot(16, elem_val_ty);
          self.emit(Instruction::LocalSet(hi_val));

          self.emit(Instruction::LocalGet(lo_addr));
          self.emit(Instruction::LocalGet(hi_val));
          self.emit_store_slot(16, elem_val_ty);

          self.emit(Instruction::LocalGet(hi_addr));
          self.emit(Instruction::LocalGet(lo_val));
          self.emit_store_slot(16, elem_val_ty);

          self.emit(Instruction::LocalGet(lo));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(lo));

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
          self.emit(Instruction::LocalGet(val_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit_store_slot(16, elem_val_ty);

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(dst));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_list_contains_index(&mut self, xs_expr: &PerceusExpr, idx_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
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

  pub(super) fn emit_list_includes(&mut self, xs_expr: &PerceusExpr, elem_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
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
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  pub(super) fn emit_set_union_locals(
    &mut self,
    acc_local: u32,
    rhs_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let elem_is_heap = classify_ownership(elem_ty).is_heap_managed() && elem_val_ty == ValType::I32;

    let rhs_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(rhs_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(rhs_len));

    let i_tmp = self.alloc_local(ValType::I32);
    let cur_elem = self.alloc_local(elem_val_ty);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(rhs_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(rhs_local));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(cur_elem));

      if elem_is_heap {
        self.emit(Instruction::LocalGet(cur_elem));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      let next_acc = self.emit_set_include_one(acc_local, cur_elem, elem_ty)?;
      self.emit(Instruction::LocalGet(next_acc));
      self.emit(Instruction::LocalSet(acc_local));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(rhs_local));
    self.emit(Instruction::Call(FN_RC_DROP));
    Ok(acc_local)
  }

  pub(super) fn emit_set_difference_locals(
    &mut self,
    acc_local: u32,
    rhs_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let elem_is_heap = classify_ownership(elem_ty).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    let rhs_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(rhs_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(rhs_len));

    let i_tmp = self.alloc_local(ValType::I32);
    let cur_elem = self.alloc_local(elem_val_ty);
    let idx_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(rhs_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(rhs_local));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(cur_elem));

      self.emit_set_find_index_with_depth(acc_local, cur_elem, elem_ty, 0)?;
      self.emit(Instruction::LocalTee(idx_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(acc_local));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::Call(FN_SET_REMOVE_AT));
      self.emit(Instruction::LocalSet(acc_local));
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(rhs_local));
    self.emit(Instruction::Call(FN_RC_DROP));
    Ok(acc_local)
  }

  pub(super) fn emit_set_intersection_locals(
    &mut self,
    lhs_local: u32,
    rhs_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let elem_is_heap = classify_ownership(elem_ty).is_heap_managed() && elem_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    let lhs_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(lhs_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(lhs_len));

    let dst = self.emit_alloc_list_of_len(lhs_len, desc_id);
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Store(mem_i32(8)));

    let i_tmp = self.alloc_local(ValType::I32);
    let out_len = self.alloc_local(ValType::I32);
    let cur_elem = self.alloc_local(elem_val_ty);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(out_len));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(lhs_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(lhs_local));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(cur_elem));

      self.emit_set_find_index_with_depth(rhs_local, cur_elem, elem_ty, 0)?;
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        if elem_is_heap {
          self.emit(Instruction::LocalGet(cur_elem));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(out_len));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(cur_elem));
        self.emit_store_slot(16, elem_val_ty);

        self.emit(Instruction::LocalGet(out_len));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(out_len));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(out_len));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(lhs_local));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(rhs_local));
    self.emit(Instruction::Call(FN_RC_DROP));
    Ok(dst)
  }

  pub(super) fn emit_set_union(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_set_variadic_op(expr_ty, &[a_expr, b_expr], SetBinOp::Union)
  }

  pub(super) fn emit_set_difference(&mut self, a_expr: &PerceusExpr, b_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let a_eff = self.effective_type(a_expr);
    self.emit_set_variadic_op(a_eff.as_ref(), &[a_expr, b_expr], SetBinOp::Difference)
  }

  pub(super) fn emit_set_intersection(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_set_variadic_op(expr_ty, &[a_expr, b_expr], SetBinOp::Intersection)
  }

  pub(super) fn emit_set_variadic_op(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    args: &[&PerceusExpr],
    op: SetBinOp,
  ) -> Result<(), PerceusCodegenError> {
    let mut elem_acc = extract_set_elem_type(expr_ty).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let mut tmps = Vec::with_capacity(args.len());
    for &arg in args {
      let eff = self.effective_type(arg);
      if let Some(et) = extract_set_elem_type(eff.as_ref()) {
        elem_acc = merge_type_evidence(&elem_acc, &et);
      }
      self.emit_expr(arg)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      tmps.push(tmp);
    }
    let mut acc = tmps[0];
    for &rhs in &tmps[1..] {
      acc = match op {
        SetBinOp::Union => self.emit_set_union_locals(acc, rhs, elem_acc.as_ref())?,
        SetBinOp::Difference => self.emit_set_difference_locals(acc, rhs, elem_acc.as_ref())?,
        SetBinOp::Intersection => self.emit_set_intersection_locals(acc, rhs, elem_acc.as_ref())?,
      };
    }
    self.emit(Instruction::LocalGet(acc));
    Ok(())
  }

  pub(super) fn emit_map_merge(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_map_variadic_merge(expr_ty, &[a_expr, b_expr])
  }

  pub(super) fn emit_map_variadic_merge(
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

    let acc = tmps[0];
    for &rhs in &tmps[1..] {
      let rhs_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(rhs));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(rhs_len));

      let i_tmp = self.alloc_local(ValType::I32);
      let entry_addr = self.alloc_local(ValType::I32);
      let k_tmp = self.alloc_local(k_val_ty);
      let v_tmp = self.alloc_local(v_val_ty);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(rhs_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(rhs));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalTee(entry_addr));
        self.emit_load_slot(16, k_val_ty);
        self.emit(Instruction::LocalSet(k_tmp));

        self.emit(Instruction::LocalGet(entry_addr));
        self.emit_load_slot(24, v_val_ty);
        self.emit(Instruction::LocalSet(v_tmp));

        if k_is_heap {
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        if v_is_heap {
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }

        let next_acc = self.emit_map_put_kv(acc, k_tmp, v_tmp, k_acc.as_ref(), v_acc.as_ref(), false)?;
        self.emit(Instruction::LocalGet(next_acc));
        self.emit(Instruction::LocalSet(acc));

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(rhs));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(acc));
    Ok(())
  }

  pub(super) fn emit_char_from_code(&mut self, code_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(code_expr)?;
    let cf = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(cf));

    // Must be integer in `0..=0x10FFFF` excluding UTF-16 surrogates `0xD800..=0xDFFF`.
    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::F64Trunc);
    self.emit(Instruction::F64Eq);

    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::F64Const(Ieee64::from(1_114_111.0)));
    self.emit(Instruction::F64Le);
    self.emit(Instruction::I32And);

    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::F64Const(Ieee64::from(55_296.0)));
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::F64Const(Ieee64::from(57_343.0)));
    self.emit(Instruction::F64Gt);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::I32And);

    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let cp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(cf));
    self.emit(Instruction::I32TruncF64U);
    self.emit(Instruction::LocalSet(cp));

    let len_local = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(cp));
    self.emit(Instruction::I32Const(0x80));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(len_local));
      let dst = self.emit_alloc_bytes_of_len(len_local, DESC_STRING);
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(cp));
      self.emit(Instruction::I32Store8(mem_u8(12)));
      self.emit(Instruction::LocalGet(dst));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(cp));
      self.emit(Instruction::I32Const(0x800));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::LocalSet(len_local));
        let dst = self.emit_alloc_bytes_of_len(len_local, DESC_STRING);
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(cp));
        self.emit(Instruction::I32Const(6));
        self.emit(Instruction::I32ShrU);
        self.emit(Instruction::I32Const(0xC0));
        self.emit(Instruction::I32Or);
        self.emit(Instruction::I32Store8(mem_u8(12)));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(cp));
        self.emit(Instruction::I32Const(0x3F));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Const(0x80));
        self.emit(Instruction::I32Or);
        self.emit(Instruction::I32Store8(mem_u8(13)));
        self.emit(Instruction::LocalGet(dst));
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(cp));
        self.emit(Instruction::I32Const(0x10000));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        {
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::LocalSet(len_local));
          let dst = self.emit_alloc_bytes_of_len(len_local, DESC_STRING);
          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32ShrU);
          self.emit(Instruction::I32Const(0xE0));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(12)));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(6));
          self.emit(Instruction::I32ShrU);
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(13)));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(14)));
          self.emit(Instruction::LocalGet(dst));
        }
        self.emit(Instruction::Else);
        {
          self.emit(Instruction::I32Const(4));
          self.emit(Instruction::LocalSet(len_local));
          let dst = self.emit_alloc_bytes_of_len(len_local, DESC_STRING);
          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(18));
          self.emit(Instruction::I32ShrU);
          self.emit(Instruction::I32Const(0xF0));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(12)));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32ShrU);
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(13)));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(6));
          self.emit(Instruction::I32ShrU);
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(14)));

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(cp));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(0x80));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store8(mem_u8(15)));
          self.emit(Instruction::LocalGet(dst));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_get_char_code(&mut self, s_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_ptr = self.alloc_local(ValType::I32);
    let byte_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(s_ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(byte_len));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let b0 = self.alloc_local(ValType::I32);
    let cp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_ptr));
    self.emit(Instruction::I32Load8U(mem_u8(12)));
    self.emit(Instruction::LocalTee(b0));
    self.emit(Instruction::I32Const(0x80));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(byte_len));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::LocalSet(cp));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(b0));
      self.emit(Instruction::I32Const(0xE0));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(byte_len));
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(b0));
        self.emit(Instruction::I32Const(0x1F));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Const(6));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::I32Load8U(mem_u8(13)));
        self.emit(Instruction::I32Const(0x3F));
        self.emit(Instruction::I32And);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::LocalSet(cp));
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(b0));
        self.emit(Instruction::I32Const(0xF0));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(byte_len));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Ne);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::Unreachable);
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0x0F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::LocalGet(s_ptr));
          self.emit(Instruction::I32Load8U(mem_u8(13)));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(6));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(s_ptr));
          self.emit(Instruction::I32Load8U(mem_u8(14)));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalSet(cp));
        }
        self.emit(Instruction::Else);
        {
          self.emit(Instruction::LocalGet(byte_len));
          self.emit(Instruction::I32Const(4));
          self.emit(Instruction::I32Ne);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::Unreachable);
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit(Instruction::LocalGet(b0));
          self.emit(Instruction::I32Const(0x07));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(18));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::LocalGet(s_ptr));
          self.emit(Instruction::I32Load8U(mem_u8(13)));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(12));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(s_ptr));
          self.emit(Instruction::I32Load8U(mem_u8(14)));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Const(6));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalGet(s_ptr));
          self.emit(Instruction::I32Load8U(mem_u8(15)));
          self.emit(Instruction::I32Const(0x3F));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalSet(cp));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(s_ptr));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(cp));
    self.emit(Instruction::F64ConvertI32U);
    Ok(())
  }

  pub(super) fn emit_str_find_index_optional(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    s_expr: &PerceusExpr,
    pat_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let fallback_opt = CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    );
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some`"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none`"))?;

    self.emit_str_find_index(s_expr, pat_expr)?;
    let idx_f = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalTee(idx_f));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(idx_f));
      self.emit(Instruction::F64Store(mem_f64(EnumLayout::payload_offset(0))));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::Else);
    {
      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_str_escape(&mut self, s_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_ptr = self.alloc_local(ValType::I32);
    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(s_ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));

    // Upper bound byte length is `2 + 2 * s_len`.
    let cap = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_len));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(2));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalSet(cap));

    let dst = self.emit_alloc_bytes_of_len(cap, DESC_STRING);
    let idx = self.alloc_local(ValType::I32);
    let out = self.alloc_local(ValType::I32);
    let ch = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::I32Const(i32::from(b'"')));
    self.emit(Instruction::I32Store8(mem_u8(12)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::LocalSet(out));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(idx));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(idx));
      self.emit(Instruction::LocalGet(s_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(s_ptr));
      self.emit(Instruction::LocalGet(idx));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::LocalSet(ch));

      // Escape `"`, `\`, `\n`, `\t`
      self.emit(Instruction::LocalGet(ch));
      self.emit(Instruction::I32Const(i32::from(b'"')));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::LocalGet(ch));
      self.emit(Instruction::I32Const(i32::from(b'\\')));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::I32Or);
      self.emit(Instruction::LocalGet(ch));
      self.emit(Instruction::I32Const(i32::from(b'\n')));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::I32Or);
      self.emit(Instruction::LocalGet(ch));
      self.emit(Instruction::I32Const(i32::from(b'\t')));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::I32Or);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(out));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(i32::from(b'\\')));
        self.emit(Instruction::I32Store8(mem_u8(12)));

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(out));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(i32::from(b'n')));
        self.emit(Instruction::I32Const(i32::from(b't')));
        self.emit(Instruction::LocalGet(ch));
        self.emit(Instruction::I32Const(i32::from(b'\n')));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::Select);
        self.emit(Instruction::LocalGet(ch));
        self.emit(Instruction::LocalGet(ch));
        self.emit(Instruction::I32Const(i32::from(b'\n')));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::LocalGet(ch));
        self.emit(Instruction::I32Const(i32::from(b'\t')));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::I32Or);
        self.emit(Instruction::Select);
        self.emit(Instruction::I32Store8(mem_u8(13)));

        self.emit(Instruction::LocalGet(out));
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(out));
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(out));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(ch));
        self.emit(Instruction::I32Store8(mem_u8(12)));
        self.emit(Instruction::LocalGet(out));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(out));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(idx));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(idx));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(out));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Const(i32::from(b'"')));
    self.emit(Instruction::I32Store8(mem_u8(12)));
    self.emit(Instruction::LocalGet(out));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalSet(out));

    // Re-copy into exact size-class string so `$free` returns to the exact bucket!
    let zero_off = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero_off));
    let exact = self.emit_str_copy_range(dst, zero_off, out);
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(s_ptr));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(exact));
    Ok(())
  }

  pub(super) fn emit_str_pad(
    &mut self,
    s_expr: &PerceusExpr,
    target_expr: &PerceusExpr,
    pad_expr: &PerceusExpr,
    is_left: bool,
  ) -> Result<(), PerceusCodegenError> {
    const MAX_PADDED_LEN: f64 = 536_870_888.0;

    self.emit_expr(s_expr)?;
    let s_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_ptr));
    self.emit_expr(target_expr)?;
    let target_f = self.alloc_local(ValType::F64);
    self.emit(Instruction::LocalSet(target_f));
    self.emit_expr(pad_expr)?;
    let pad_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(pad_ptr));

    // Match native `pad_target_len`: reject > MAX_PADDED_LEN, map NaN or <= 0 to 0, else floor.
    self.emit(Instruction::LocalGet(target_f));
    self.emit(Instruction::F64Const(Ieee64::from(MAX_PADDED_LEN)));
    self.emit(Instruction::F64Gt);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;

    let target_chars = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(target_f));
    self.emit(Instruction::LocalGet(target_f));
    self.emit(Instruction::F64Ne);
    self.emit(Instruction::LocalGet(target_f));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Le);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::Else);
    self.emit(Instruction::LocalGet(target_f));
    self.emit(Instruction::F64Floor);
    self.emit(Instruction::I32TruncSatF64S);
    self.emit(Instruction::End);
    self.block_depth -= 1;
    self.emit(Instruction::LocalSet(target_chars));

    let s_chars = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_ptr));
    self.emit(Instruction::Call(FN_RC_DUP));
    self.emit(Instruction::LocalGet(s_ptr));
    self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
    self.emit(Instruction::I32TruncSatF64S);
    self.emit(Instruction::LocalSet(s_chars));

    let pad_bytes = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(pad_ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(pad_bytes));

    let res_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(pad_bytes));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::LocalGet(s_chars));
    self.emit(Instruction::LocalGet(target_chars));
    self.emit(Instruction::I32GeS);
    self.emit(Instruction::I32Or);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(pad_ptr));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(s_ptr));
      self.emit(Instruction::LocalSet(res_ptr));
    }
    self.emit(Instruction::Else);
    {
      let needed_chars = self.alloc_local(ValType::I32);
      let pad_chars = self.alloc_local(ValType::I32);
      let full_reps = self.alloc_local(ValType::I32);
      let rem_chars = self.alloc_local(ValType::I32);
      let rem_bytes = self.alloc_local(ValType::I32);
      let s_bytes = self.alloc_local(ValType::I32);
      let total_bytes = self.alloc_local(ValType::I32);
      let aligned = self.alloc_local(ValType::I32);
      let dst_off = self.alloc_local(ValType::I32);
      let rep_i = self.alloc_local(ValType::I32);

      self.emit(Instruction::LocalGet(target_chars));
      self.emit(Instruction::LocalGet(s_chars));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(needed_chars));

      self.emit(Instruction::LocalGet(pad_ptr));
      self.emit(Instruction::Call(FN_RC_DUP));
      self.emit(Instruction::LocalGet(pad_ptr));
      self.emit(Instruction::Call(FN_STR_CHAR_COUNT));
      self.emit(Instruction::I32TruncSatF64S);
      self.emit(Instruction::LocalSet(pad_chars));

      self.emit(Instruction::LocalGet(needed_chars));
      self.emit(Instruction::LocalGet(pad_chars));
      self.emit(Instruction::I32DivU);
      self.emit(Instruction::LocalSet(full_reps));

      self.emit(Instruction::LocalGet(needed_chars));
      self.emit(Instruction::LocalGet(pad_chars));
      self.emit(Instruction::I32RemU);
      self.emit(Instruction::LocalSet(rem_chars));

      self.emit(Instruction::LocalGet(pad_ptr));
      self.emit(Instruction::LocalGet(rem_chars));
      self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
      self.emit(Instruction::LocalSet(rem_bytes));

      self.emit(Instruction::LocalGet(s_ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(s_bytes));

      self.emit(Instruction::LocalGet(full_reps));
      self.emit(Instruction::LocalGet(pad_bytes));
      self.emit(Instruction::I32Mul);
      self.emit(Instruction::LocalGet(rem_bytes));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(s_bytes));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(total_bytes));

      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Const(19));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Const(-8));
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalTee(aligned));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(res_ptr));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Store(mem_i32(0)));
      self.emit(Instruction::LocalGet(res_ptr));
      self.emit(Instruction::LocalGet(aligned));
      self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::I32Const((LARGE_BLOCK_SIZE_TAG << 16) | DESC_STRING));
      self.emit(Instruction::Else);
      self.emit(Instruction::LocalGet(aligned));
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(DESC_STRING));
      self.emit(Instruction::I32Or);
      self.emit(Instruction::End);
      self.block_depth -= 1;
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(res_ptr));
      self.emit(Instruction::LocalGet(total_bytes));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(res_ptr));
      self.emit(Instruction::I32Const(12));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(dst_off));

      if !is_left {
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(s_bytes));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(s_bytes));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(dst_off));
      }

      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(rep_i));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(rep_i));
        self.emit(Instruction::LocalGet(full_reps));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(pad_ptr));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(pad_bytes));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(pad_bytes));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(dst_off));
        self.emit(Instruction::LocalGet(rep_i));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(rep_i));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(rem_bytes));
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(pad_ptr));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(rem_bytes));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(rem_bytes));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(dst_off));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      if is_left {
        self.emit(Instruction::LocalGet(dst_off));
        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::I32Const(12));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(s_bytes));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
      }

      self.emit(Instruction::LocalGet(s_ptr));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(pad_ptr));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(res_ptr));
    Ok(())
  }

  pub(super) fn emit_str_split(
    &mut self,
    s_expr: &PerceusExpr,
    sep_expr: &PerceusExpr,
    keep_empty: bool,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_ptr));
    self.emit_expr(sep_expr)?;
    let sep_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(sep_ptr));

    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));

    let sep_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(sep_ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(sep_len));

    let zero_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero_len));
    let list_ptr = self.emit_alloc_list_of_len(zero_len, DESC_LIST_HEAP);

    self.emit(Instruction::LocalGet(sep_len));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      // Empty separator: split into single UTF-8 scalar strings.
      let pos = self.alloc_local(ValType::I32);
      let next_pos = self.alloc_local(ValType::I32);
      let ch_idx = self.alloc_local(ValType::I32);
      let seg_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(pos));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(ch_idx));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(pos));
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(ch_idx));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(ch_idx));

        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::LocalGet(ch_idx));
        self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
        self.emit(Instruction::LocalTee(next_pos));
        self.emit(Instruction::LocalGet(pos));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(seg_len));

        let seg = self.emit_str_copy_range(s_ptr, pos, seg_len);
        let old_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(old_len));
        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::I32Const(DESC_LIST_HEAP));
        self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
        self.emit(Instruction::LocalSet(list_ptr));
        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::LocalGet(old_len));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(seg));
        self.emit(Instruction::I32Store(mem_i32(16)));
        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::LocalGet(old_len));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Store(mem_i32(8)));

        self.emit(Instruction::LocalGet(next_pos));
        self.emit(Instruction::LocalSet(pos));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }
    self.emit(Instruction::Else);
    {
      let cursor = self.alloc_local(ValType::I32);
      let seg_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(cursor));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        let found = self.emit_str_find_byte_offset_from(s_ptr, sep_ptr, cursor);
        self.emit(Instruction::LocalGet(found));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::I32LtS);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(s_len));
          self.emit(Instruction::LocalGet(cursor));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(seg_len));
          if !keep_empty {
            self.emit(Instruction::LocalGet(seg_len));
            self.emit(Instruction::I32Const(0));
            self.emit(Instruction::I32GtU);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
          }
          let seg = self.emit_str_copy_range(s_ptr, cursor, seg_len);
          let old_len = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(list_ptr));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalSet(old_len));
          self.emit(Instruction::LocalGet(list_ptr));
          self.emit(Instruction::I32Const(DESC_LIST_HEAP));
          self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
          self.emit(Instruction::LocalSet(list_ptr));
          self.emit(Instruction::LocalGet(list_ptr));
          self.emit(Instruction::LocalGet(old_len));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(seg));
          self.emit(Instruction::I32Store(mem_i32(16)));
          self.emit(Instruction::LocalGet(list_ptr));
          self.emit(Instruction::LocalGet(old_len));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Store(mem_i32(8)));
          if !keep_empty {
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
          self.emit(Instruction::Br(2));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(found));
        self.emit(Instruction::LocalGet(cursor));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(seg_len));
        if !keep_empty {
          self.emit(Instruction::LocalGet(seg_len));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32GtU);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
        }
        let seg = self.emit_str_copy_range(s_ptr, cursor, seg_len);
        let old_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(old_len));
        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::I32Const(DESC_LIST_HEAP));
        self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
        self.emit(Instruction::LocalSet(list_ptr));
        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::LocalGet(old_len));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(seg));
        self.emit(Instruction::I32Store(mem_i32(16)));
        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::LocalGet(old_len));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Store(mem_i32(8)));
        if !keep_empty {
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }

        self.emit(Instruction::LocalGet(found));
        self.emit(Instruction::LocalGet(sep_len));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(cursor));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::LocalGet(s_ptr));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(sep_ptr));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(list_ptr));
    Ok(())
  }

  pub(super) fn emit_str_split_lines(&mut self, s_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(s_expr)?;
    let s_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(s_ptr));
    let one = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::LocalSet(one));
    let sep_ptr = self.emit_alloc_bytes_of_len(one, DESC_STRING);
    self.emit(Instruction::LocalGet(sep_ptr));
    self.emit(Instruction::I32Const(i32::from(b'\n')));
    self.emit(Instruction::I32Store8(mem_u8(12)));

    let s_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(s_ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(s_len));

    let zero_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero_len));
    let list_ptr = self.emit_alloc_list_of_len(zero_len, DESC_LIST_HEAP);

    let cursor = self.alloc_local(ValType::I32);
    let seg_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(cursor));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      let found = self.emit_str_find_byte_offset_from(s_ptr, sep_ptr, cursor);
      self.emit(Instruction::LocalGet(found));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32LtS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(cursor));
        self.emit(Instruction::LocalGet(s_len));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(s_len));
          self.emit(Instruction::LocalGet(cursor));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(seg_len));
          let seg = self.emit_str_copy_range(s_ptr, cursor, seg_len);
          let old_len = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(list_ptr));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalSet(old_len));
          self.emit(Instruction::LocalGet(list_ptr));
          self.emit(Instruction::I32Const(DESC_LIST_HEAP));
          self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
          self.emit(Instruction::LocalSet(list_ptr));
          self.emit(Instruction::LocalGet(list_ptr));
          self.emit(Instruction::LocalGet(old_len));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(seg));
          self.emit(Instruction::I32Store(mem_i32(16)));
          self.emit(Instruction::LocalGet(list_ptr));
          self.emit(Instruction::LocalGet(old_len));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Store(mem_i32(8)));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
        self.emit(Instruction::Br(2));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      // Trim optional '\r' immediately before '\n'.
      self.emit(Instruction::LocalGet(found));
      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalTee(seg_len));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::LocalGet(found));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load8U(mem_u8(11)));
        self.emit(Instruction::I32Const(i32::from(b'\r')));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(seg_len));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(seg_len));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let seg = self.emit_str_copy_range(s_ptr, cursor, seg_len);
      let old_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(list_ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(old_len));
      self.emit(Instruction::LocalGet(list_ptr));
      self.emit(Instruction::I32Const(DESC_LIST_HEAP));
      self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
      self.emit(Instruction::LocalSet(list_ptr));
      self.emit(Instruction::LocalGet(list_ptr));
      self.emit(Instruction::LocalGet(old_len));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(seg));
      self.emit(Instruction::I32Store(mem_i32(16)));
      self.emit(Instruction::LocalGet(list_ptr));
      self.emit(Instruction::LocalGet(old_len));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(found));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(cursor));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(s_ptr));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(sep_ptr));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(list_ptr));
    Ok(())
  }

  pub(super) fn emit_list_repeat(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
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
        self.emit(Instruction::LocalGet(item_loc));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(list_ptr));
      self.emit(Instruction::LocalGet(idx));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(item_loc));
      match elem_vt {
        ValType::F64 => self.emit(Instruction::F64Store(mem_f64(16))),
        _ => self.emit(Instruction::I32Store(mem_i32(16))),
      }

      self.emit(Instruction::LocalGet(idx));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(idx));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    self.emit(Instruction::End);
    self.block_depth -= 1;

    if elem_is_heap {
      self.emit(Instruction::LocalGet(item_loc));
      self.emit(Instruction::Call(FN_RC_DROP));
    }

    self.emit(Instruction::LocalGet(list_ptr));
    Ok(())
  }

  pub(super) fn emit_list_range(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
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

      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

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
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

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
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::I32Const(DESC_LIST_SCALAR));
        self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
        self.emit(Instruction::LocalSet(list_ptr));

        self.emit(Instruction::LocalGet(list_ptr));
        self.emit(Instruction::LocalGet(len_i));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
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
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.block_depth -= 1;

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

  pub(super) fn emit_list_sort(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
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

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(src_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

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
      self.emit(Instruction::LocalGet(src_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(v));
      if elem_is_heap {
        self.emit(Instruction::LocalGet(v));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(v));
      self.emit_store_slot(16, elem_val_ty);

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(src_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));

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

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(right_v));

        if let Some(f_local) = fn_tmp {
          let sig_idx = self.intern_sig(vec![ValType::I32, elem_val_ty, elem_val_ty], vec![ValType::F64]);
          if elem_is_heap {
            self.emit(Instruction::LocalGet(left_v));
            self.emit(Instruction::Call(FN_RC_DUP));
            self.emit(Instruction::LocalGet(right_v));
            self.emit(Instruction::Call(FN_RC_DUP));
          }
          self.emit(Instruction::LocalGet(f_local));
          self.emit(Instruction::Call(FN_RC_DUP));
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

            self.emit(Instruction::LocalGet(k));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalSet(k));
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

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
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

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    if let Some(f_local) = fn_tmp {
      self.emit(Instruction::LocalGet(f_local));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(super) fn emit_gt_locals(&mut self, ty: &CalcitTypeAnnotation, left_v: u32, right_v: u32) {
    let val_ty = wasm_val_type(ty);
    if val_ty == ValType::F64 {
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
    } else if matches!(ty, CalcitTypeAnnotation::String | CalcitTypeAnnotation::Buffer) {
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

        self.emit(Instruction::LocalGet(k));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(k));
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
    } else if matches!(ty, CalcitTypeAnnotation::Tag) {
      // Compare Tags by lexicographical name order (using `tag_ids: BTreeMap<String, i32>` rank)
      // rather than raw interning order.
      let rank_of = |cg: &mut Self, tag_local: u32| -> u32 {
        let rank_loc = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::I32Const(i32::MAX));
        cg.emit(Instruction::LocalSet(rank_loc));
        let mut open = 0usize;
        for (lex_rank, (_, &tid)) in cg.registry.tag_ids.iter().enumerate() {
          cg.emit(Instruction::LocalGet(tag_local));
          cg.emit(Instruction::I32Const(tid));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Empty));
          cg.block_depth += 1;
          open += 1;
          cg.emit(Instruction::I32Const(lex_rank as i32));
          cg.emit(Instruction::LocalSet(rank_loc));
          cg.emit(Instruction::Else);
        }
        for _ in 0..open {
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
        }
        rank_loc
      };
      let lr = rank_of(self, left_v);
      let rr = rank_of(self, right_v);
      self.emit(Instruction::LocalGet(lr));
      self.emit(Instruction::LocalGet(rr));
      self.emit(Instruction::I32GtS);
    } else {
      self.emit(Instruction::LocalGet(left_v));
      self.emit(Instruction::LocalGet(right_v));
      self.emit(Instruction::I32GtS);
    }
  }

  pub(super) fn emit_list_sort_by(&mut self, xs_expr: &PerceusExpr, key_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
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
        self.emit(Instruction::LocalGet(src_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }

      let len_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(src_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(len_tmp));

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
        self.emit(Instruction::LocalGet(src_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(v));
        if elem_is_heap {
          self.emit(Instruction::LocalGet(v));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(v));
        self.emit_store_slot(16, elem_val_ty);

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(src_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(j_tmp));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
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

          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(j_tmp));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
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

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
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

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(src_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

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
      self.emit(Instruction::LocalGet(src_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(v));
      if elem_is_heap {
        self.emit(Instruction::LocalGet(v));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(v));
      self.emit_store_slot(16, elem_val_ty);

      if elem_is_heap {
        self.emit(Instruction::LocalGet(v));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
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
      self.emit(Instruction::LocalGet(keys_list));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(k));
      self.emit_store_slot(16, key_val_ty);

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(src_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));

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

        self.emit(Instruction::LocalGet(keys_list));
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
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

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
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

        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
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

        self.emit(Instruction::LocalGet(keys_list));
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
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

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(keys_list));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(super) fn emit_list_butlast(&mut self, xs_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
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
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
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
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(v));
        if elem_is_heap {
          self.emit(Instruction::LocalGet(v));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(v));
        self.emit_store_slot(16, elem_val_ty);

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(dst));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_list_assoc_neighbor(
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

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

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
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(v));
      if elem_is_heap {
        self.emit(Instruction::LocalGet(v));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      let dst_idx = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(ins_pos));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(dst_idx));

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(dst_idx));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(v));
      self.emit_store_slot(16, elem_val_ty);

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(ins_pos));
    self.emit(Instruction::I32Const(3));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalGet(val_tmp));
    self.emit_store_slot(16, elem_val_ty);

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(super) fn emit_list_find(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
    index_only: bool,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();
    let raw_elem = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_ty = if let Some(sig) = &fn_sig
      && let Some(p0) = sig.arg_types.first()
    {
      merge_type_evidence(&raw_elem, p0)
    } else {
      raw_elem
    };
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;

    let fallback_opt = CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![if index_only {
        Arc::new(CalcitTypeAnnotation::Number)
      } else {
        elem_ty
      }]),
    );
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some`"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none`"))?;

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));
    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let sig_idx = self.intern_sig(vec![ValType::I32, elem_val_ty], vec![ValType::I32]);
    let i_tmp = self.alloc_local(ValType::I32);
    let found_idx = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::I32Const(-1));
    self.emit(Instruction::LocalSet(found_idx));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let elem_tmp = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(elem_tmp));
      if elem_is_heap {
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalSet(found_idx));
      self.emit(Instruction::Br(2));
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));

    self.emit(Instruction::LocalGet(found_idx));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      if index_only {
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::LocalGet(found_idx));
        self.emit(Instruction::F64ConvertI32U);
        self.emit(Instruction::F64Store(mem_f64(EnumLayout::payload_offset(0))));
      } else {
        let hit = self.alloc_local(elem_val_ty);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(found_idx));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(hit));
        if elem_is_heap {
          self.emit(Instruction::LocalGet(hit));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::LocalGet(hit));
        self.emit_store_slot(EnumLayout::payload_offset(0), elem_val_ty);
      }
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_list_map_indexed(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();

    let raw_in_elem = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let in_elem_ty = if let Some(sig) = &fn_sig
      && let Some(p1) = sig.arg_types.get(1)
    {
      merge_type_evidence(&raw_in_elem, p1)
    } else {
      raw_in_elem
    };
    let in_val_ty = wasm_val_type(in_elem_ty.as_ref());
    let in_is_heap = classify_ownership(in_elem_ty.as_ref()).is_heap_managed() && in_val_ty == ValType::I32;

    let raw_out_elem = extract_list_elem_type(expr_ty).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let out_elem_ty = if let Some(sig) = &fn_sig {
      merge_type_evidence(&raw_out_elem, &sig.return_type)
    } else {
      raw_out_elem
    };
    let out_val_ty = wasm_val_type(out_elem_ty.as_ref());
    let out_is_heap = classify_ownership(out_elem_ty.as_ref()).is_heap_managed() && out_val_ty == ValType::I32;
    let out_desc_id = if out_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));
    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let dst = self.emit_alloc_list_of_len(len_tmp, out_desc_id);
    let sig_idx = self.intern_sig(vec![ValType::I32, ValType::F64, in_val_ty], vec![out_val_ty]);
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

      let elem_tmp = self.alloc_local(in_val_ty);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, in_val_ty);
      self.emit(Instruction::LocalSet(elem_tmp));
      if in_is_heap {
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::F64ConvertI32U);
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      let mapped = self.alloc_local(out_val_ty);
      self.emit(Instruction::LocalSet(mapped));

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(mapped));
      self.emit_store_slot(16, out_val_ty);

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(super) fn emit_list_each(&mut self, xs_expr: &PerceusExpr, fn_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();
    let raw_in_elem = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let in_elem_ty = if let Some(sig) = &fn_sig
      && let Some(p0) = sig.arg_types.first()
    {
      merge_type_evidence(&raw_in_elem, p0)
    } else {
      raw_in_elem
    };
    let in_val_ty = wasm_val_type(in_elem_ty.as_ref());
    let in_is_heap = classify_ownership(in_elem_ty.as_ref()).is_heap_managed() && in_val_ty == ValType::I32;

    let ret_ty = fn_sig
      .as_ref()
      .map(|s| s.return_type.clone())
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Unit));
    let ret_val_ty = wasm_val_type(ret_ty.as_ref());
    let ret_is_heap = classify_ownership(ret_ty.as_ref()).is_heap_managed() && ret_val_ty == ValType::I32;

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));
    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let sig_idx = self.intern_sig(vec![ValType::I32, in_val_ty], vec![ret_val_ty]);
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

      let elem_tmp = self.alloc_local(in_val_ty);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, in_val_ty);
      self.emit(Instruction::LocalSet(elem_tmp));
      if in_is_heap {
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      if ret_is_heap {
        self.emit(Instruction::Call(FN_RC_DROP));
      } else {
        self.emit(Instruction::Drop);
      }

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::I32Const(0));
    Ok(())
  }

  pub(super) fn emit_list_flat_map(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();
    let raw_in_elem = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let in_elem_ty = if let Some(sig) = &fn_sig
      && let Some(p0) = sig.arg_types.first()
    {
      merge_type_evidence(&raw_in_elem, p0)
    } else {
      raw_in_elem
    };
    let in_val_ty = wasm_val_type(in_elem_ty.as_ref());
    let in_is_heap = classify_ownership(in_elem_ty.as_ref()).is_heap_managed() && in_val_ty == ValType::I32;

    let raw_out_elem = extract_list_elem_type(expr_ty).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let out_elem_ty = if let Some(sig) = &fn_sig
      && let Some(sub_elem) = extract_list_elem_type(sig.return_type.as_ref())
    {
      merge_type_evidence(&raw_out_elem, &sub_elem)
    } else {
      raw_out_elem
    };
    let out_val_ty = wasm_val_type(out_elem_ty.as_ref());
    let out_is_heap = classify_ownership(out_elem_ty.as_ref()).is_heap_managed() && out_val_ty == ValType::I32;
    let out_desc_id = if out_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));
    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let acc_ptr = self.emit_alloc_list_of_len(zero, out_desc_id);

    let sig_idx = self.intern_sig(vec![ValType::I32, in_val_ty], vec![ValType::I32]);
    let i_tmp = self.alloc_local(ValType::I32);
    let j_tmp = self.alloc_local(ValType::I32);
    let sub_ptr = self.alloc_local(ValType::I32);
    let sub_len = self.alloc_local(ValType::I32);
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

      let elem_tmp = self.alloc_local(in_val_ty);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, in_val_ty);
      self.emit(Instruction::LocalSet(elem_tmp));
      if in_is_heap {
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      self.emit(Instruction::LocalTee(sub_ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(sub_len));

      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(j_tmp));
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::LocalGet(sub_len));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        let item = self.alloc_local(out_val_ty);
        self.emit(Instruction::LocalGet(sub_ptr));
        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, out_val_ty);
        self.emit(Instruction::LocalSet(item));
        if out_is_heap {
          self.emit(Instruction::LocalGet(item));
          self.emit(Instruction::Call(FN_RC_DUP));
        }

        let old_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(acc_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(old_len));
        self.emit(Instruction::LocalGet(acc_ptr));
        self.emit(Instruction::I32Const(out_desc_id));
        self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
        self.emit(Instruction::LocalSet(acc_ptr));
        self.emit(Instruction::LocalGet(acc_ptr));
        self.emit(Instruction::LocalGet(old_len));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(item));
        self.emit_store_slot(16, out_val_ty);
        self.emit(Instruction::LocalGet(acc_ptr));
        self.emit(Instruction::LocalGet(old_len));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Store(mem_i32(8)));

        self.emit(Instruction::LocalGet(j_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(j_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(sub_ptr));
      self.emit(Instruction::Call(FN_RC_DROP));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(acc_ptr));
    Ok(())
  }

  pub(super) fn emit_list_join_string(&mut self, xs_expr: &PerceusExpr, sep_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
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

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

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
        self.emit(Instruction::LocalGet(sep_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
        self.emit(Instruction::LocalGet(acc));
        self.emit(Instruction::LocalGet(sep_tmp));
        self.emit(Instruction::Call(FN_STR_CONCAT));
        self.emit(Instruction::LocalSet(acc));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let elem_tmp = self.alloc_local(elem_val_ty);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(elem_tmp));
      if elem_is_heap {
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      let item_str = self.emit_local_to_str(elem_tmp, elem_ty.as_ref(), true, true)?;
      self.emit(Instruction::LocalGet(acc));
      self.emit(Instruction::LocalGet(item_str));
      self.emit(Instruction::Call(FN_STR_CONCAT));
      self.emit(Instruction::LocalSet(acc));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(sep_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(acc));
    Ok(())
  }

  pub(super) fn emit_collection_min_max(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    recv_expr: &PerceusExpr,
    is_max: bool,
  ) -> Result<(), PerceusCodegenError> {
    let fallback_opt = CalcitTypeAnnotation::TypeRef(
      Arc::from("calcit.core/Option"),
      Arc::new(vec![Arc::new(CalcitTypeAnnotation::Number)]),
    );
    let opt_ty = if expr_ty.is_option_type() && !contains_incomplete_type_slot(expr_ty) {
      expr_ty
    } else {
      &fallback_opt
    };
    let opt_layout = self.resolve_enum_layout(None, opt_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some`"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none`"))?;

    self.emit_expr(recv_expr)?;
    let r_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(r_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(len_tmp));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(r_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::Else);
    {
      let best = self.alloc_local(ValType::F64);
      let cur = self.alloc_local(ValType::F64);
      let i_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(r_tmp));
      self.emit(Instruction::F64Load(mem_f64(16)));
      self.emit(Instruction::LocalSet(best));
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

        self.emit(Instruction::LocalGet(r_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::F64Load(mem_f64(16)));
        self.emit(Instruction::LocalTee(cur));
        self.emit(Instruction::LocalGet(best));
        if is_max {
          self.emit(Instruction::F64Gt);
        } else {
          self.emit(Instruction::F64Lt);
        }
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(cur));
        self.emit(Instruction::LocalSet(best));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(r_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

      let ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(opt_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(ptr));
      self.emit(Instruction::I32Const(opt_layout.kind_and_size));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(best));
      self.emit(Instruction::F64Store(mem_f64(EnumLayout::payload_offset(0))));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_destruct_list(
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
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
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
        self.emit(Instruction::LocalGet(head));
        self.emit(Instruction::Call(FN_RC_DUP));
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
          self.emit(Instruction::LocalGet(v));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(v));
        self.emit_store_slot(16, elem_val_ty);

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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

  pub(super) fn emit_map_includes(&mut self, map_expr: &PerceusExpr, val_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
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

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let i_tmp = self.alloc_local(ValType::I32);
    let found = self.alloc_local(ValType::I32);
    let cur_v = self.alloc_local(val_wasm_ty);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(found));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(24, val_wasm_ty);
      self.emit(Instruction::LocalSet(cur_v));

      self.emit_borrowed_equals(map_v_ty.as_ref(), cur_v, needle, 0)?;
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(found));
      self.emit(Instruction::Br(2));
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    if val_is_heap {
      self.emit(Instruction::LocalGet(needle));
      self.emit(Instruction::Call(FN_RC_DROP));
    }
    self.emit(Instruction::LocalGet(found));
    Ok(())
  }

  pub(super) fn emit_map_keys(&mut self, expr_ty: &CalcitTypeAnnotation, map_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let key_ty = extract_map_kv_types(map_eff.as_ref())
      .map(|(kt, _)| kt)
      .or_else(|| extract_set_elem_type(expr_ty))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let key_val_ty = wasm_val_type(key_ty.as_ref());
    let key_is_heap = classify_ownership(key_ty.as_ref()).is_heap_managed() && key_val_ty == ValType::I32;
    let desc_id = if key_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let set_ptr = self.emit_alloc_list_of_len(len_tmp, desc_id);
    let i_tmp = self.alloc_local(ValType::I32);
    let k_tmp = self.alloc_local(key_val_ty);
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

      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, key_val_ty);
      self.emit(Instruction::LocalSet(k_tmp));
      if key_is_heap {
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      self.emit(Instruction::LocalGet(set_ptr));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(k_tmp));
      self.emit_store_slot(16, key_val_ty);

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(set_ptr));
    Ok(())
  }

  pub(super) fn emit_map_to_pairs(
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

    let coll_desc = if as_set { DESC_SET_HEAP } else { DESC_LIST_HEAP };
    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let out_ptr = self.emit_alloc_list_of_len(len_tmp, coll_desc);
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
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(entry));

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(16, k_val_ty);
      self.emit(Instruction::LocalSet(k_tmp));
      if k_is_heap {
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(24, v_val_ty);
      self.emit(Instruction::LocalSet(v_tmp));
      if v_is_heap {
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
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

      self.emit(Instruction::LocalGet(out_ptr));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(pair_ptr));
      self.emit(Instruction::I32Store(mem_i32(16)));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(out_ptr));
    Ok(())
  }

  pub(super) fn emit_set_to_list(&mut self, set_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let set_eff = self.effective_type(set_expr);
    let elem_ty = extract_set_elem_type(set_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(set_expr)?;
    let set_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(set_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let dst = self.emit_alloc_list_of_len(len_tmp, desc_id);
    let i_tmp = self.alloc_local(ValType::I32);
    let v = self.alloc_local(elem_val_ty);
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

      self.emit(Instruction::LocalGet(set_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(v));
      if elem_is_heap {
        self.emit(Instruction::LocalGet(v));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(v));
      self.emit_store_slot(16, elem_val_ty);

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(set_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(super) fn emit_map_foldl(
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

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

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
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(entry));

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(16, k_val_ty);
      self.emit(Instruction::LocalSet(k_tmp));
      if k_is_heap {
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(24, v_val_ty);
      self.emit(Instruction::LocalSet(v_tmp));
      if v_is_heap {
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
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

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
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

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(acc_tmp));
    Ok(())
  }

  pub(super) fn emit_collection_every_or_any(
    &mut self,
    xs_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
    is_every: bool,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();
    let map_kv = extract_map_kv_types(xs_eff.as_ref());
    let raw_elem = extract_list_elem_type(xs_eff.as_ref())
      .or_else(|| extract_set_elem_type(xs_eff.as_ref()))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_ty = if map_kv.is_some() {
      fn_sig.as_ref().and_then(|s| s.arg_types.first().cloned()).unwrap_or_else(|| {
        let (k, v) = map_kv.clone().unwrap();
        Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k, v])))
      })
    } else if let Some(sig) = &fn_sig
      && let Some(p0) = sig.arg_types.first()
    {
      merge_type_evidence(&raw_elem, p0)
    } else {
      raw_elem
    };
    let elem_vt = if map_kv.is_some() {
      ValType::I32
    } else {
      wasm_val_type(elem_ty.as_ref())
    };
    let elem_heap = map_kv.is_some() || (classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_vt == ValType::I32);

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let sig_idx = self.intern_sig(vec![ValType::I32, elem_vt], vec![ValType::I32]);
    let i_tmp = self.alloc_local(ValType::I32);
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::I32Const(i32::from(is_every)));
    self.emit(Instruction::LocalSet(res_tmp));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let elem_tmp = self.alloc_local(elem_vt);
      if let Some((ref kt, ref vt)) = map_kv {
        let k_vt = wasm_val_type(kt.as_ref());
        let v_vt = wasm_val_type(vt.as_ref());
        let k_heap = classify_ownership(kt.as_ref()).is_heap_managed() && k_vt == ValType::I32;
        let v_heap = classify_ownership(vt.as_ref()).is_heap_managed() && v_vt == ValType::I32;
        let entry = self.alloc_local(ValType::I32);
        let k_tmp = self.alloc_local(k_vt);
        let v_tmp = self.alloc_local(v_vt);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(entry));
        self.emit(Instruction::LocalGet(entry));
        self.emit_load_slot(16, k_vt);
        self.emit(Instruction::LocalSet(k_tmp));
        if k_heap {
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(entry));
        self.emit_load_slot(24, v_vt);
        self.emit(Instruction::LocalSet(v_tmp));
        if v_heap {
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        let pair_as_list = extract_list_elem_type(elem_ty.as_ref()).is_some();
        let pair_ptr = if !pair_as_list && let Ok(s_layout) = self.resolve_struct_layout(None, elem_ty.as_ref(), None) {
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
        self.emit(Instruction::LocalGet(pair_ptr));
        self.emit(Instruction::LocalSet(elem_tmp));
      } else {
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_vt);
        self.emit(Instruction::LocalSet(elem_tmp));
        if elem_heap {
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
      }

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      if is_every {
        self.emit(Instruction::I32Eqz);
      }
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::I32Const(i32::from(!is_every)));
        self.emit(Instruction::LocalSet(res_tmp));
        self.emit(Instruction::Br(2));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  pub(super) fn emit_map_fold_kv(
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

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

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
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(entry));

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(16, k_vt);
      self.emit(Instruction::LocalSet(k_tmp));
      if k_heap {
        self.emit(Instruction::LocalGet(k_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(24, v_vt);
      self.emit(Instruction::LocalSet(v_tmp));
      if v_heap {
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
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

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(acc_tmp));
    Ok(())
  }

  pub(super) fn emit_list_distinct(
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

      self.emit(Instruction::LocalGet(list_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_vt);
      self.emit(Instruction::LocalSet(elem_tmp));

      self.emit_set_find_index_with_depth(out_list, elem_tmp, elem_ty.as_ref(), 0)?;
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32LtS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        if elem_heap {
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        let old_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(out_list));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(old_len));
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

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(list_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(out_list));
    Ok(())
  }

  pub(super) fn emit_fold_shortcut(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    init_expr: &PerceusExpr,
    default_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
    reverse: bool,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let init_eff = self.effective_type(init_expr);
    let default_eff = self.effective_type(default_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();

    let map_kv = extract_map_kv_types(xs_eff.as_ref());
    let raw_elem = extract_list_elem_type(xs_eff.as_ref())
      .or_else(|| extract_set_elem_type(xs_eff.as_ref()))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_ty = if map_kv.is_some() {
      fn_sig.as_ref().and_then(|s| s.arg_types.get(1).cloned()).unwrap_or_else(|| {
        let (k, v) = map_kv.clone().unwrap();
        Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k, v])))
      })
    } else if let Some(sig) = &fn_sig
      && let Some(p1) = sig.arg_types.get(1)
    {
      merge_type_evidence(&raw_elem, p1)
    } else {
      raw_elem
    };
    let elem_val_ty = if map_kv.is_some() {
      ValType::I32
    } else {
      wasm_val_type(elem_ty.as_ref())
    };
    let elem_is_heap = map_kv.is_some() || (classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32);

    let mut acc_ty = merge_type_evidence(&Arc::new(expr_ty.clone()), &init_eff);
    acc_ty = merge_type_evidence(&acc_ty, &default_eff);
    if let Some(sig) = &fn_sig
      && let Some(p0) = sig.arg_types.first()
    {
      acc_ty = merge_type_evidence(&acc_ty, p0);
    }
    let acc_val_ty = wasm_val_type(acc_ty.as_ref());
    let acc_is_heap = classify_ownership(acc_ty.as_ref()).is_heap_managed() && acc_val_ty == ValType::I32;

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(init_expr)?;
    let acc_tmp = self.alloc_local(acc_val_ty);
    self.emit(Instruction::LocalSet(acc_tmp));

    self.emit_expr(default_expr)?;
    let default_tmp = self.alloc_local(acc_val_ty);
    self.emit(Instruction::LocalSet(default_tmp));

    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let sig_idx = self.intern_sig(vec![ValType::I32, acc_val_ty, elem_val_ty], vec![ValType::I32]);
    let i_tmp = self.alloc_local(ValType::I32);
    let broke_tmp = self.alloc_local(ValType::I32);
    let out_tmp = self.alloc_local(acc_val_ty);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(broke_tmp));
    if reverse {
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::LocalSet(i_tmp));
    } else {
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));
    }

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      if reverse {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalSet(i_tmp));
      } else {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));
      }

      let elem_tmp = self.alloc_local(elem_val_ty);
      if let Some((ref kt, ref vt)) = map_kv {
        let k_vt = wasm_val_type(kt.as_ref());
        let v_vt = wasm_val_type(vt.as_ref());
        let k_heap = classify_ownership(kt.as_ref()).is_heap_managed() && k_vt == ValType::I32;
        let v_heap = classify_ownership(vt.as_ref()).is_heap_managed() && v_vt == ValType::I32;
        let entry = self.alloc_local(ValType::I32);
        let k_tmp = self.alloc_local(k_vt);
        let v_tmp = self.alloc_local(v_vt);
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(entry));
        self.emit(Instruction::LocalGet(entry));
        self.emit_load_slot(16, k_vt);
        self.emit(Instruction::LocalSet(k_tmp));
        if k_heap {
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(entry));
        self.emit_load_slot(24, v_vt);
        self.emit(Instruction::LocalSet(v_tmp));
        if v_heap {
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        let pair_as_list = extract_list_elem_type(elem_ty.as_ref()).is_some();
        let pair_ptr = if !pair_as_list && let Ok(s_layout) = self.resolve_struct_layout(None, elem_ty.as_ref(), None) {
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
        self.emit(Instruction::LocalGet(pair_ptr));
        self.emit(Instruction::LocalSet(elem_tmp));
      } else {
        self.emit(Instruction::LocalGet(xs_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));
        if elem_is_heap {
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
      }

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));

      let res_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(acc_tmp));
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      self.emit(Instruction::LocalSet(res_ptr));

      // `res_ptr` is DESC_ANON_ENUM: offset 8 = Bool tag (bit 31 set for Bool, bit 0 = 0/1), offset 24 = payload 0.
      let flag_tmp = self.alloc_local(ValType::I32);
      let next_acc = self.alloc_local(acc_val_ty);
      self.emit(Instruction::LocalGet(res_ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalSet(flag_tmp));
      self.emit(Instruction::LocalGet(res_ptr));
      self.emit_load_slot(24, acc_val_ty);
      self.emit(Instruction::LocalSet(next_acc));
      if acc_is_heap {
        self.emit(Instruction::LocalGet(next_acc));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(res_ptr));
      self.emit(Instruction::Call(FN_RC_DROP));

      self.emit(Instruction::LocalGet(flag_tmp));
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(next_acc));
        self.emit(Instruction::LocalSet(out_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::LocalSet(broke_tmp));
        self.emit(Instruction::Br(2));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(next_acc));
      self.emit(Instruction::LocalSet(acc_tmp));

      if !reverse {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
      }
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(xs_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));

    self.emit(Instruction::LocalGet(broke_tmp));
    self.emit(Instruction::If(BlockType::Result(acc_val_ty)));
    self.block_depth += 1;
    {
      if acc_is_heap {
        self.emit(Instruction::LocalGet(default_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(out_tmp));
    }
    self.emit(Instruction::Else);
    {
      if acc_is_heap {
        self.emit(Instruction::LocalGet(acc_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      self.emit(Instruction::LocalGet(default_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_list_to_set(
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

      self.emit(Instruction::LocalGet(list_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(elem_tmp));
      if elem_is_heap {
        self.emit(Instruction::LocalGet(elem_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      let next_set = self.emit_set_include_one(acc_set, elem_tmp, elem_ty.as_ref())?;
      self.emit(Instruction::LocalGet(next_set));
      self.emit(Instruction::LocalSet(acc_set));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(list_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(acc_set));
    Ok(())
  }

  pub(super) fn emit_map_vals(&mut self, expr_ty: &CalcitTypeAnnotation, map_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let map_eff = self.effective_type(map_expr);
    let val_ty = extract_map_kv_types(map_eff.as_ref())
      .map(|(_, vt)| vt)
      .or_else(|| extract_list_elem_type(expr_ty))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let val_vt = wasm_val_type(val_ty.as_ref());
    let val_is_heap = classify_ownership(val_ty.as_ref()).is_heap_managed() && val_vt == ValType::I32;
    let desc_id = if val_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let list_ptr = self.emit_alloc_list_of_len(len_tmp, desc_id);
    let i_tmp = self.alloc_local(ValType::I32);
    let v_tmp = self.alloc_local(val_vt);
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

      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(24, val_vt);
      self.emit(Instruction::LocalSet(v_tmp));
      if val_is_heap {
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      self.emit(Instruction::LocalGet(list_ptr));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(v_tmp));
      self.emit_store_slot(16, val_vt);

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(list_ptr));
    Ok(())
  }

  pub(super) fn emit_map_key_set_diff(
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
    let a_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(a_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(a_len));

    self.emit_expr(b_expr)?;
    let b_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(b_tmp));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let out_set = self.emit_alloc_list_of_len(zero, set_desc);

    let i_tmp = self.alloc_local(ValType::I32);
    let k_tmp = self.alloc_local(key_vt);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(a_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(a_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, key_vt);
      self.emit(Instruction::LocalSet(k_tmp));

      self.emit_map_find_index_with_depth(b_tmp, k_tmp, key_ty.as_ref(), 0)?;
      self.emit(Instruction::I32Const(0));
      if want_common {
        self.emit(Instruction::I32GeS);
      } else {
        self.emit(Instruction::I32LtS);
      }
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        if key_is_heap {
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        let next = self.emit_set_include_one(out_set, k_tmp, key_ty.as_ref())?;
        self.emit(Instruction::LocalGet(next));
        self.emit(Instruction::LocalSet(out_set));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(a_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(b_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(out_set));
    Ok(())
  }

  pub(super) fn emit_map_diff_new(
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
    let a_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(a_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(a_len));

    self.emit_expr(b_expr)?;
    let b_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(b_tmp));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let out_map = self.emit_alloc_map_of_len(zero, m_desc);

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
      self.emit(Instruction::LocalGet(a_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let entry = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(a_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(entry));

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(16, k_vt);
      self.emit(Instruction::LocalSet(k_tmp));

      self.emit_map_find_index_with_depth(b_tmp, k_tmp, k_ty.as_ref(), 0)?;
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32LtS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(entry));
        self.emit_load_slot(24, v_vt);
        self.emit(Instruction::LocalSet(v_tmp));
        if k_heap {
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        if v_heap {
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        let next = self.emit_map_put_kv(out_map, k_tmp, v_tmp, k_ty.as_ref(), v_ty.as_ref(), false)?;
        self.emit(Instruction::LocalGet(next));
        self.emit(Instruction::LocalSet(out_map));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(a_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(b_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(out_map));
    Ok(())
  }

  pub(super) fn emit_map_diff_triple(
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

    let fallback_triple = Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k_ty.clone(), va_ty, vb_ty.clone()])));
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
    let a_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(a_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(a_len));

    self.emit_expr(b_expr)?;
    let b_tmp = self.alloc_local(ValType::I32);
    let b_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(b_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(b_len));

    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let drop_keys = self.emit_alloc_list_of_len(zero, set_desc);
    let new_diff = self.emit_alloc_map_of_len(zero, new_map_desc);
    let common_list = self.emit_alloc_list_of_len(zero, DESC_LIST_HEAP);

    // Pass 1 over `a`: populate `drop_keys` (missing in `b`) and `common_list` (present in `b`).
    let i_tmp = self.alloc_local(ValType::I32);
    let k_tmp = self.alloc_local(k_vt);
    let va_tmp = self.alloc_local(va_vt);
    let vb_tmp = self.alloc_local(vb_vt);
    let b_idx = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(a_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let entry_a = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(a_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(entry_a));

      self.emit(Instruction::LocalGet(entry_a));
      self.emit_load_slot(16, k_vt);
      self.emit(Instruction::LocalSet(k_tmp));

      self.emit_map_find_index_with_depth(b_tmp, k_tmp, k_ty.as_ref(), 0)?;
      self.emit(Instruction::LocalTee(b_idx));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(entry_a));
        self.emit_load_slot(24, va_vt);
        self.emit(Instruction::LocalSet(va_tmp));

        self.emit(Instruction::LocalGet(b_tmp));
        self.emit(Instruction::LocalGet(b_idx));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(24, vb_vt);
        self.emit(Instruction::LocalSet(vb_tmp));

        if k_heap {
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        if va_heap {
          self.emit(Instruction::LocalGet(va_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        if vb_heap {
          self.emit(Instruction::LocalGet(vb_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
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

        let old_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(common_list));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(old_len));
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
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        let next = self.emit_set_include_one(drop_keys, k_tmp, k_ty.as_ref())?;
        self.emit(Instruction::LocalGet(next));
        self.emit(Instruction::LocalSet(drop_keys));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    // Pass 2 over `b`: populate `new_diff` (entries in `b` missing from `a`).
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(b_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let entry_b = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(b_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(entry_b));

      self.emit(Instruction::LocalGet(entry_b));
      self.emit_load_slot(16, k_vt);
      self.emit(Instruction::LocalSet(k_tmp));

      self.emit_map_find_index_with_depth(a_tmp, k_tmp, k_ty.as_ref(), 0)?;
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32LtS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(entry_b));
        self.emit_load_slot(24, vb_vt);
        self.emit(Instruction::LocalSet(vb_tmp));
        if k_heap {
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        if vb_heap {
          self.emit(Instruction::LocalGet(vb_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        let next = self.emit_map_put_kv(new_diff, k_tmp, vb_tmp, k_ty.as_ref(), vb_ty.as_ref(), false)?;
        self.emit(Instruction::LocalGet(next));
        self.emit(Instruction::LocalSet(new_diff));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(a_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(b_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));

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

  pub(super) fn emit_set_destruct(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    set_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let set_eff = self.effective_type(set_expr);
    let elem_ty = extract_set_elem_type(set_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;
    let set_desc = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    let out_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let none_idx = out_layout
      .resolve_variant_index(&EdnTag::new("none"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "SetDestruct missing `:none`"))?;
    let some_idx = out_layout
      .resolve_variant_index(&EdnTag::new("some"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "SetDestruct missing `:some`"))?;

    self.emit_expr(set_expr)?;
    let set_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(set_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(len_tmp));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(set_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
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
      self.emit(Instruction::LocalGet(set_tmp));
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(head));
      if elem_is_heap {
        self.emit(Instruction::LocalGet(head));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      let tail_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(tail_len));
      let tail_ptr = self.emit_alloc_list_of_len(tail_len, set_desc);

      let i_tmp = self.alloc_local(ValType::I32);
      let v = self.alloc_local(elem_val_ty);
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

        self.emit(Instruction::LocalGet(set_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(v));
        if elem_is_heap {
          self.emit(Instruction::LocalGet(v));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(3));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(v));
        self.emit_store_slot(16, elem_val_ty);

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(set_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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

  pub(super) fn emit_map_destruct(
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
    let m_desc = map_desc_id(k_heap, v_heap);

    let out_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let none_idx = out_layout
      .resolve_variant_index(&EdnTag::new("none"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "MapDestruct missing `:none`"))?;
    let some_idx = out_layout
      .resolve_variant_index(&EdnTag::new("some"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "MapDestruct missing `:some`"))?;

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(len_tmp));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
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
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit_load_slot(16, k_vt);
      self.emit(Instruction::LocalSet(k0));
      if k_heap {
        self.emit(Instruction::LocalGet(k0));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit_load_slot(24, v_vt);
      self.emit(Instruction::LocalSet(v0));
      if v_heap {
        self.emit(Instruction::LocalGet(v0));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      let tail_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(tail_len));
      let tail_ptr = self.emit_alloc_map_of_len(tail_len, m_desc);

      let i_tmp = self.alloc_local(ValType::I32);
      let tk = self.alloc_local(k_vt);
      let tv = self.alloc_local(v_vt);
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

        let src_entry = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(map_tmp));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(src_entry));

        self.emit(Instruction::LocalGet(src_entry));
        self.emit_load_slot(16, k_vt);
        self.emit(Instruction::LocalSet(tk));
        if k_heap {
          self.emit(Instruction::LocalGet(tk));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(src_entry));
        self.emit_load_slot(24, v_vt);
        self.emit(Instruction::LocalSet(tv));
        if v_heap {
          self.emit(Instruction::LocalGet(tv));
          self.emit(Instruction::Call(FN_RC_DUP));
        }

        let dst_entry = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(dst_entry));

        self.emit(Instruction::LocalGet(dst_entry));
        self.emit(Instruction::LocalGet(tk));
        self.emit_store_slot(16, k_vt);
        self.emit(Instruction::LocalGet(dst_entry));
        self.emit(Instruction::LocalGet(tv));
        self.emit_store_slot(24, v_vt);

        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(i_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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

  pub(super) fn emit_str_destruct(&mut self, expr_ty: &CalcitTypeAnnotation, s_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let out_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let none_idx = out_layout
      .resolve_variant_index(&EdnTag::new("none"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "StringDestruct missing `:none`"))?;
    let some_idx = out_layout
      .resolve_variant_index(&EdnTag::new("some"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "StringDestruct missing `:some`"))?;

    self.emit_expr(s_expr)?;
    let s_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(s_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(len_tmp));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));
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
      let first_end = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::Call(FN_STR_CHAR_TO_BYTE));
      self.emit(Instruction::LocalSet(first_end));

      let zero = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(zero));
      let head_str = self.emit_str_copy_range(s_tmp, zero, first_end);

      let tail_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::LocalGet(first_end));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::LocalSet(tail_len));
      let tail_str = self.emit_str_copy_range(s_tmp, first_end, tail_len);

      self.emit(Instruction::LocalGet(s_tmp));
      self.emit(Instruction::Call(FN_RC_DROP));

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
      self.emit(Instruction::LocalGet(head_str));
      self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(tail_str));
      self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(1))));
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(super) fn emit_map_filter_map_kv(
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
          self.emit(Instruction::LocalGet(k_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        let v_tmp = self.alloc_local(in_v_vt);
        self.emit(Instruction::LocalGet(map_tmp));
        self.emit_load_slot(24, in_v_vt);
        self.emit(Instruction::LocalSet(v_tmp));
        if in_v_heap {
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::Call(FN_RC_DUP));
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
        self.emit(Instruction::LocalGet(map_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
      }
      if !fn_expr.borrowed {
        self.emit(Instruction::LocalGet(cb_tmp));
        self.emit(Instruction::Call(FN_RC_DROP));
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

    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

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
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(entry));

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(16, in_k_vt);
      self.emit(Instruction::LocalSet(k_in));
      if in_k_heap {
        self.emit(Instruction::LocalGet(k_in));
        self.emit(Instruction::Call(FN_RC_DUP));
      }
      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(24, in_v_vt);
      self.emit(Instruction::LocalSet(v_in));
      if in_v_heap {
        self.emit(Instruction::LocalGet(v_in));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::Call(FN_RC_DUP));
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
          self.emit(Instruction::LocalGet(k_out));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        self.emit(Instruction::LocalGet(dec_ptr));
        self.emit_load_slot(EnumLayout::payload_offset(1), out_v_vt);
        self.emit(Instruction::LocalSet(v_out));
        if out_v_heap {
          self.emit(Instruction::LocalGet(v_out));
          self.emit(Instruction::Call(FN_RC_DUP));
        }
        let next_map = self.emit_map_put_kv(out_map, k_out, v_out, out_k_ty.as_ref(), out_v_ty.as_ref(), false)?;
        self.emit(Instruction::LocalGet(next_map));
        self.emit(Instruction::LocalSet(out_map));
        let _ = out_map;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(dec_ptr));
      self.emit(Instruction::Call(FN_RC_DROP));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(out_map));
    Ok(())
  }

  pub(super) fn emit_buf_list_new(&mut self) -> Result<(), PerceusCodegenError> {
    let zero = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(zero));
    let inner = self.emit_alloc_list_of_len(zero, DESC_LIST_SCALAR);

    let kind_and_size = (MIN_ALLOC_BYTES << 16) | (DESC_BUF_LIST & 0xFFFF);
    let buf = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(MIN_ALLOC_BYTES));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(buf));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));
    self.emit(Instruction::LocalGet(buf));
    self.emit(Instruction::LocalGet(inner));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(buf));
    Ok(())
  }

  pub(super) fn emit_buf_list_push(&mut self, buf_expr: &PerceusExpr, item_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let item_eff = self.effective_type(item_expr);
    let item_vt = wasm_val_type(item_eff.as_ref());
    let item_is_heap = effective_ownership(item_expr.ownership, item_eff.as_ref()).is_heap_managed() && item_vt == ValType::I32;
    let desc_id = if item_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(buf_expr)?;
    let buf = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(buf));
    self.emit_expr(item_expr)?;
    let item = self.alloc_local(item_vt);
    self.emit(Instruction::LocalSet(item));

    let inner = self.alloc_local(ValType::I32);
    let old_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(buf));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(inner));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(old_len));

    self.emit(Instruction::LocalGet(inner));
    self.emit(Instruction::I32Const(desc_id));
    self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
    self.emit(Instruction::LocalSet(inner));

    self.emit(Instruction::LocalGet(inner));
    self.emit(Instruction::LocalGet(old_len));
    self.emit(Instruction::I32Const(3));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalGet(item));
    self.emit_store_slot(16, item_vt);

    self.emit(Instruction::LocalGet(inner));
    self.emit(Instruction::LocalGet(old_len));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(buf));
    self.emit(Instruction::LocalGet(inner));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(buf));
    Ok(())
  }

  pub(super) fn emit_buf_list_concat(&mut self, buf_expr: &PerceusExpr, list_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let rhs_eff = self.effective_type(list_expr);
    let elem_ty = extract_list_elem_type(rhs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_vt = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_vt == ValType::I32;
    let desc_id = if elem_is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

    self.emit_expr(buf_expr)?;
    let buf = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(buf));
    self.emit_expr(list_expr)?;
    let rhs = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(rhs));

    let rhs_len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(rhs));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(rhs_len));

    let inner = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(buf));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(inner));

    let i_tmp = self.alloc_local(ValType::I32);
    let item = self.alloc_local(elem_vt);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(rhs_len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(rhs));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, elem_vt);
      self.emit(Instruction::LocalSet(item));
      if elem_is_heap {
        self.emit(Instruction::LocalGet(item));
        self.emit(Instruction::Call(FN_RC_DUP));
      }

      let old_len = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(inner));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(old_len));

      self.emit(Instruction::LocalGet(inner));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
      self.emit(Instruction::LocalSet(inner));

      self.emit(Instruction::LocalGet(inner));
      self.emit(Instruction::LocalGet(old_len));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(item));
      self.emit_store_slot(16, elem_vt);

      self.emit(Instruction::LocalGet(inner));
      self.emit(Instruction::LocalGet(old_len));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(buf));
    self.emit(Instruction::LocalGet(inner));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(rhs));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(buf));
    Ok(())
  }

  pub(super) fn emit_buf_list_count(&mut self, buf_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(buf_expr)?;
    let buf = self.alloc_local(ValType::I32);
    let len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(buf));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len));

    self.emit(Instruction::LocalGet(buf));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(len));
    self.emit(Instruction::F64ConvertI32U);
    Ok(())
  }

  pub(super) fn emit_buf_list_to_list(&mut self, buf_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    self.emit_expr(buf_expr)?;
    let buf = self.alloc_local(ValType::I32);
    let inner = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(buf));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(inner));
    self.emit(Instruction::Call(FN_RC_DUP));

    self.emit(Instruction::LocalGet(buf));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(inner));
    Ok(())
  }

  pub(super) fn emit_buffer_new(&mut self, args: &[PerceusExpr]) -> Result<(), PerceusCodegenError> {
    let mut bytes_locals = Vec::with_capacity(args.len());
    for arg in args {
      if let PerceusExprKind::Literal(TypedLiteral::Str(hex)) = &arg.kind {
        let b = self.alloc_local(ValType::I32);
        if hex.len() == 2
          && hex.bytes().all(|ch| ch.is_ascii_hexdigit())
          && let Ok(byte) = u8::from_str_radix(hex.as_ref(), 16)
        {
          self.emit(Instruction::I32Const(i32::from(byte)));
          self.emit(Instruction::LocalSet(b));
        } else {
          self.emit(Instruction::Unreachable);
        }
        bytes_locals.push(b);
        continue;
      }
      let arg_ty = self.effective_type(arg);
      if matches!(arg_ty.as_ref(), CalcitTypeAnnotation::String) {
        self.emit_expr(arg)?;
        let s_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(s_ptr));
        // Validate 2-hex-digit string at runtime
        self.emit(Instruction::LocalGet(s_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Empty));
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);

        let b = self.alloc_local(ValType::I32);
        let nib = self.alloc_local(ValType::I32);
        let ch = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(b));
        for byte_off in [12u64, 13u64] {
          self.emit(Instruction::LocalGet(s_ptr));
          self.emit(Instruction::I32Load8U(mem_u8(byte_off)));
          self.emit(Instruction::LocalTee(ch));
          self.emit(Instruction::I32Const(b'0' as i32));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::LocalGet(ch));
          self.emit(Instruction::I32Const(b'9' as i32));
          self.emit(Instruction::I32LeU);
          self.emit(Instruction::I32And);
          self.emit(Instruction::If(BlockType::Empty));
          self.emit(Instruction::LocalGet(ch));
          self.emit(Instruction::I32Const(b'0' as i32));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(nib));
          self.emit(Instruction::Else);
          self.emit(Instruction::LocalGet(ch));
          self.emit(Instruction::I32Const(0x20));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalTee(ch));
          self.emit(Instruction::I32Const(b'a' as i32));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::LocalGet(ch));
          self.emit(Instruction::I32Const(b'f' as i32));
          self.emit(Instruction::I32LeU);
          self.emit(Instruction::I32And);
          self.emit(Instruction::If(BlockType::Empty));
          self.emit(Instruction::LocalGet(ch));
          self.emit(Instruction::I32Const(b'a' as i32 - 10));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(nib));
          self.emit(Instruction::Else);
          self.emit(Instruction::Unreachable);
          self.emit(Instruction::End);
          self.emit(Instruction::End);

          self.emit(Instruction::LocalGet(b));
          self.emit(Instruction::I32Const(4));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::LocalGet(nib));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::LocalSet(b));
        }
        if effective_ownership(arg.ownership, arg_ty.as_ref()).is_heap_managed() {
          self.emit(Instruction::LocalGet(s_ptr));
          self.emit(Instruction::Call(FN_RC_DROP));
        }
        bytes_locals.push(b);
        continue;
      }

      self.emit_expr(arg)?;
      let f = self.alloc_local(ValType::F64);
      self.emit(Instruction::LocalTee(f));
      self.emit(Instruction::LocalGet(f));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Ne);
      self.emit(Instruction::LocalGet(f));
      self.emit(Instruction::F64Const(Ieee64::from(0.0)));
      self.emit(Instruction::F64Lt);
      self.emit(Instruction::I32Or);
      self.emit(Instruction::LocalGet(f));
      self.emit(Instruction::F64Const(Ieee64::from(255.0)));
      self.emit(Instruction::F64Gt);
      self.emit(Instruction::I32Or);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let b = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(f));
      self.emit(Instruction::I32TruncSatF64U);
      self.emit(Instruction::LocalSet(b));
      bytes_locals.push(b);
    }

    let len_local = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(bytes_locals.len() as i32));
    self.emit(Instruction::LocalSet(len_local));
    let ptr = self.emit_alloc_bytes_of_len(len_local, DESC_BUFFER);
    for (i, b) in bytes_locals.into_iter().enumerate() {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(b));
      self.emit(Instruction::I32Store8(mem_u8(12 + i as u64)));
    }
    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(super) fn emit_buffer_to_utf8(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    buffer: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let ok = layout
      .resolve_variant_index(&EdnTag::new("ok"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "UTF-8 Result layout missing `:ok`"))?;
    let err = layout
      .resolve_variant_index(&EdnTag::new("err"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "UTF-8 Result layout missing `:err`"))?;
    let size = layout.total_bytes;
    let header = layout.kind_and_size;
    let validate = self
      .component
      .fn_utf8_valid
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "missing UTF-8 validator"))?;

    let src = self.alloc_local(ValType::I32);
    let bytes = self.alloc_local(ValType::I32);
    let len = self.alloc_local(ValType::I32);
    let variant = self.alloc_local(ValType::I32);
    let payload = self.alloc_local(ValType::I32);
    let result = self.alloc_local(ValType::I32);

    self.emit_expr(buffer)?;
    self.emit(Instruction::LocalTee(src));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len));
    self.emit(Instruction::LocalGet(src));
    self.emit(Instruction::I32Const(12));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalTee(bytes));
    self.emit(Instruction::LocalGet(len));
    self.emit_raw(Instruction::Call(validate));
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.emit(Instruction::I32Const(ok as i32));
    self.emit(Instruction::LocalSet(variant));
    self.emit(Instruction::LocalGet(bytes));
    self.emit(Instruction::LocalGet(len));
    self.emit(Instruction::Call(FN_STR_FROM_RODATA));
    self.emit(Instruction::Else);
    self.emit(Instruction::I32Const(err as i32));
    self.emit(Instruction::LocalSet(variant));
    let (addr, len) = self.registry.lookup_string(BUFFER_UTF8_ERROR);
    self.emit(Instruction::I32Const(addr));
    self.emit(Instruction::I32Const(len));
    self.emit(Instruction::Call(FN_STR_FROM_RODATA));
    self.emit(Instruction::End);
    self.emit(Instruction::LocalSet(payload));
    self.emit(Instruction::LocalGet(src));
    self.emit(Instruction::Call(FN_RC_DROP));

    self.emit(Instruction::I32Const(size));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(result));
    self.emit(Instruction::I32Const(header));
    self.emit(Instruction::I32Store(mem_i32(4)));
    self.emit(Instruction::LocalGet(result));
    self.emit(Instruction::LocalGet(variant));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(result));
    self.emit(Instruction::LocalGet(payload));
    self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));
    self.emit(Instruction::LocalGet(result));
    Ok(())
  }

  pub(super) fn emit_buffer_recode(&mut self, src_expr: &PerceusExpr, target_desc: i32) -> Result<(), PerceusCodegenError> {
    self.emit_expr(src_expr)?;
    let src = self.alloc_local(ValType::I32);
    let len = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(src));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len));

    let dst = self.emit_alloc_bytes_of_len(len, target_desc);
    let i_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::LocalGet(len));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Load8U(mem_u8(12)));
      self.emit(Instruction::I32Store8(mem_u8(12)));

      self.emit(Instruction::LocalGet(i_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(i_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(src));
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }
}
