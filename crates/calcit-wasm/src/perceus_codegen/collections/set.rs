//! `Set` lowering helpers for [`FnCodegen`] backed by the 32-way Perceus HAMT runtime.

use super::*;

impl<'a> FnCodegen<'a> {
  /// Inserts `elem_local` into `set_local` (consuming `set_local` and `elem_local`),
  /// returning a local holding the resulting `Set` pointer.
  pub(in crate::perceus_codegen) fn emit_set_include_one(
    &mut self,
    set_local: u32,
    elem_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let elem_is_heap = classify_ownership(elem_ty).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };
    let flags = hamt_slot_mode(elem_ty);

    let hash_tmp = self.alloc_local(ValType::I32);
    self.emit_borrowed_hash(elem_ty, elem_local, 0)?;
    self.emit(Instruction::LocalSet(hash_tmp));

    let out_set = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(set_local));
    self.emit(Instruction::I32Const(desc_id));
    self.emit_push_slot_i64(elem_local, elem_val_ty);
    self.emit(Instruction::LocalGet(hash_tmp));
    self.emit(Instruction::I32Const(flags));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::Call(FN_HAMT_SET_INCLUDE));
    self.emit(Instruction::LocalSet(out_set));
    Ok(out_set)
  }

  /// Removes `elem_local` from `set_local` (consuming `set_local`, borrowing `elem_local`),
  /// returning a local holding the resulting `Set` pointer.
  pub(in crate::perceus_codegen) fn emit_set_exclude_one(
    &mut self,
    set_local: u32,
    elem_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let key_mode = hamt_slot_mode(elem_ty);
    let hash_tmp = self.alloc_local(ValType::I32);
    self.emit_borrowed_hash(elem_ty, elem_local, 0)?;
    self.emit(Instruction::LocalSet(hash_tmp));

    let out_set = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(set_local));
    self.emit_push_slot_i64(elem_local, elem_val_ty);
    self.emit(Instruction::LocalGet(hash_tmp));
    self.emit(Instruction::I32Const(key_mode));
    self.emit(Instruction::Call(FN_HAMT_SET_EXCLUDE));
    self.emit(Instruction::LocalSet(out_set));
    Ok(out_set)
  }

  pub(in crate::perceus_codegen) fn emit_set_literal(
    &mut self,
    set_ty: &CalcitTypeAnnotation,
    fallback_elem_ty: Option<&CalcitTypeAnnotation>,
    elements: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let mut elem_acc = extract_set_elem_type(set_ty)
      .or_else(|| fallback_elem_ty.map(|t| Arc::new(t.clone())))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let mut evaluated: Vec<u32> = Vec::with_capacity(elements.len());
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
      evaluated.push(tmp);
    }

    let is_heap = if !elements.is_empty() {
      any_elem_heap || classify_ownership(elem_acc.as_ref()).is_heap_managed()
    } else {
      classify_ownership(elem_acc.as_ref()).is_heap_managed()
    };
    let desc_id = if is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };
    let mut ptr = self.emit_alloc_empty_hamt(desc_id);
    let flags = hamt_slot_mode(elem_acc.as_ref());
    let elem_vt = wasm_val_type(elem_acc.as_ref());

    for elem_tmp in evaluated {
      let hash_tmp = self.alloc_local(ValType::I32);
      self.emit_borrowed_hash(elem_acc.as_ref(), elem_tmp, 0)?;
      self.emit(Instruction::LocalSet(hash_tmp));

      let next_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(desc_id));
      self.emit_push_slot_i64(elem_tmp, elem_vt);
      self.emit(Instruction::LocalGet(hash_tmp));
      self.emit(Instruction::I32Const(flags));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::Call(FN_HAMT_SET_INCLUDE));
      self.emit(Instruction::LocalSet(next_ptr));
      ptr = next_ptr;
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_set_contains(
    &mut self,
    set_expr: &PerceusExpr,
    elem_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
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

    self.emit_set_contains_local(set_tmp, elem_tmp, merged_elem.as_ref())?;
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(res_tmp));

    if elem_is_heap {
      self.emit_rc_drop(elem_tmp);
    }
    self.emit_rc_drop(set_tmp);
    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_set_include(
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

  pub(in crate::perceus_codegen) fn emit_set_exclude(
    &mut self,
    set_expr: &PerceusExpr,
    item_exprs: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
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

    self.emit_expr(set_expr)?;
    let mut set_tmp = self.alloc_local(ValType::I32);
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
      set_tmp = self.emit_set_exclude_one(set_tmp, item_tmp, elem_acc.as_ref())?;
      if elem_is_heap {
        self.emit_rc_drop(item_tmp);
      }
    }

    self.emit(Instruction::LocalGet(set_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_set_union_locals(
    &mut self,
    acc_local: u32,
    rhs_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let elem_is_heap = classify_ownership(elem_ty).is_heap_managed() && elem_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    let cursor = self.alloc_local(ValType::I32);
    let ep = self.alloc_local(ValType::I32);
    let cur_elem = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalGet(rhs_local));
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
      self.emit_load_slot(0, elem_val_ty);
      self.emit(Instruction::LocalSet(cur_elem));
      if elem_is_heap {
        self.emit_rc_dup(cur_elem);
      }

      self.emit(Instruction::LocalGet(acc_local));
      self.emit(Instruction::I32Const(desc_id));
      self.emit_push_slot_i64(cur_elem, elem_val_ty);
      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(12)));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::Call(FN_HAMT_SET_INCLUDE));
      self.emit(Instruction::LocalSet(acc_local));

      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(cursor));
    self.emit(Instruction::Call(FN_FREE));
    self.emit_rc_drop(rhs_local);
    Ok(acc_local)
  }

  pub(in crate::perceus_codegen) fn emit_set_difference_locals(
    &mut self,
    acc_local: u32,
    rhs_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);

    let cursor = self.alloc_local(ValType::I32);
    let ep = self.alloc_local(ValType::I32);
    let cur_elem = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalGet(rhs_local));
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
      self.emit_load_slot(0, elem_val_ty);
      self.emit(Instruction::LocalSet(cur_elem));

      self.emit(Instruction::LocalGet(acc_local));
      self.emit_push_slot_i64(cur_elem, elem_val_ty);
      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(12)));
      self.emit(Instruction::I32Const(0xFF));
      self.emit(Instruction::I32And);
      self.emit(Instruction::Call(FN_HAMT_SET_EXCLUDE));
      self.emit(Instruction::LocalSet(acc_local));

      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(cursor));
    self.emit(Instruction::Call(FN_FREE));
    self.emit_rc_drop(rhs_local);
    Ok(acc_local)
  }

  pub(in crate::perceus_codegen) fn emit_set_intersection_locals(
    &mut self,
    lhs_local: u32,
    rhs_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let elem_is_heap = classify_ownership(elem_ty).is_heap_managed() && elem_val_ty == ValType::I32;
    let desc_id = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    let dst = self.emit_alloc_empty_hamt(desc_id);
    let cursor = self.alloc_local(ValType::I32);
    let ep = self.alloc_local(ValType::I32);
    let cur_elem = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalGet(lhs_local));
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
      self.emit_load_slot(0, elem_val_ty);
      self.emit(Instruction::LocalSet(cur_elem));

      self.emit(Instruction::LocalGet(rhs_local));
      self.emit_push_slot_i64(cur_elem, elem_val_ty);
      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(12)));
      self.emit(Instruction::I32Const(0xFF));
      self.emit(Instruction::I32And);
      self.emit(Instruction::Call(FN_HAMT_SET_CONTAINS));
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        if elem_is_heap {
          self.emit_rc_dup(cur_elem);
        }
        self.emit(Instruction::LocalGet(dst));
        self.emit(Instruction::I32Const(desc_id));
        self.emit_push_slot_i64(cur_elem, elem_val_ty);
        self.emit(Instruction::LocalGet(ep));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalGet(ep));
        self.emit(Instruction::I32Load(mem_i32(12)));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::Call(FN_HAMT_SET_INCLUDE));
        self.emit(Instruction::LocalSet(dst));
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
    self.emit_rc_drop(lhs_local);
    self.emit_rc_drop(rhs_local);
    Ok(dst)
  }

  pub(in crate::perceus_codegen) fn emit_set_union(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_set_variadic_op(expr_ty, &[a_expr, b_expr], SetBinOp::Union)
  }

  pub(in crate::perceus_codegen) fn emit_set_difference(
    &mut self,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let a_eff = self.effective_type(a_expr);
    self.emit_set_variadic_op(a_eff.as_ref(), &[a_expr, b_expr], SetBinOp::Difference)
  }

  pub(in crate::perceus_codegen) fn emit_set_intersection(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_set_variadic_op(expr_ty, &[a_expr, b_expr], SetBinOp::Intersection)
  }

  pub(in crate::perceus_codegen) fn emit_set_variadic_op(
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

  pub(in crate::perceus_codegen) fn emit_set_to_list(&mut self, set_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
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
    let cursor = self.alloc_local(ValType::I32);
    let ep = self.alloc_local(ValType::I32);
    let i_tmp = self.alloc_local(ValType::I32);
    let v = self.alloc_local(elem_val_ty);
    self.emit(Instruction::LocalGet(set_tmp));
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
      self.emit_load_slot(0, elem_val_ty);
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

    self.emit(Instruction::LocalGet(cursor));
    self.emit(Instruction::Call(FN_FREE));
    self.emit_rc_drop(set_tmp);
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_set_destruct(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    set_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let set_eff = self.effective_type(set_expr);
    let elem_ty = extract_set_elem_type(set_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let elem_val_ty = wasm_val_type(elem_ty.as_ref());
    let elem_is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && elem_val_ty == ValType::I32;

    let out_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let none_idx = out_layout
      .resolve_variant_index(&EdnTag::new("none"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "SetDestruct missing `:none`"))?;
    let some_idx = out_layout
      .resolve_variant_index(&EdnTag::new("some"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "SetDestruct missing `:some`"))?;

    self.emit_expr(set_expr)?;
    let set_tmp = self.alloc_local(ValType::I32);
    let ep = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(set_tmp));
    self.emit(Instruction::Call(FN_HAMT_FIRST_ENTRY));
    self.emit(Instruction::LocalTee(ep));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit_rc_drop(set_tmp);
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
      let h0 = self.alloc_local(ValType::I32);
      let km0 = self.alloc_local(ValType::I32);

      self.emit(Instruction::LocalGet(ep));
      self.emit_load_slot(0, elem_val_ty);
      self.emit(Instruction::LocalSet(head));
      if elem_is_heap {
        self.emit_rc_dup(head);
      }

      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(h0));

      self.emit(Instruction::LocalGet(ep));
      self.emit(Instruction::I32Load(mem_i32(12)));
      self.emit(Instruction::I32Const(0xFF));
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalSet(km0));

      let tail_ptr = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(set_tmp));
      self.emit_push_slot_i64(head, elem_val_ty);
      self.emit(Instruction::LocalGet(h0));
      self.emit(Instruction::LocalGet(km0));
      self.emit(Instruction::Call(FN_HAMT_SET_EXCLUDE));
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
