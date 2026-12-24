//! `Set` lowering helpers for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn emit_set_find_index_with_depth(
    &mut self,
    set_local: u32,
    needle_local: u32,
    elem_ty: &CalcitTypeAnnotation,
    depth: usize,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_find_index_with_stride(set_local, needle_local, elem_ty, 3, depth)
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
    let total_bytes = collection_hashed_total_bytes(cap, 3);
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

    if cap > HASH_INDEX_THRESHOLD {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(cap));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::Call(FN_HASHED_COLL_INIT_TRAILER));
    }

    for (elem_tmp, v_ty) in evaluated {
      self.emit_set_find_index_with_depth(ptr, elem_tmp, elem_acc.as_ref(), 0)?;
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      if is_heap {
        self.emit_rc_drop(elem_tmp);
      }
      self.emit(Instruction::Else);
      {
        let cur_len = self.emit_load_collection_len(ptr);

        self.emit_slot_addr(ptr, cur_len, 3);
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

    self.emit_set_find_index_with_depth(set_tmp, elem_tmp, merged_elem.as_ref(), 0)?;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(res_tmp));

    if elem_is_heap {
      self.emit_rc_drop(elem_tmp);
    }
    self.emit_rc_drop(set_tmp);
    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_set_include_one(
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
        self.emit_rc_drop(elem_local);
      }
      self.emit(Instruction::LocalGet(set_local));
    }
    self.emit(Instruction::Else);
    {
      let old_len = self.emit_load_collection_len(set_local);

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
        self.emit_rc_drop(item_tmp);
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

  pub(in crate::perceus_codegen) fn emit_set_union_locals(
    &mut self,
    acc_local: u32,
    rhs_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<u32, PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
    let elem_is_heap = classify_ownership(elem_ty).is_heap_managed() && elem_val_ty == ValType::I32;

    let rhs_len = self.emit_load_collection_len(rhs_local);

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

      self.emit_slot_addr(rhs_local, i_tmp, 3);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(cur_elem));

      if elem_is_heap {
        self.emit_rc_dup(cur_elem);
      }
      let next_acc = self.emit_set_include_one(acc_local, cur_elem, elem_ty)?;
      self.emit(Instruction::LocalGet(next_acc));
      self.emit(Instruction::LocalSet(acc_local));

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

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
    let elem_is_heap = classify_ownership(elem_ty).is_heap_managed();
    let desc_id = if elem_is_heap { DESC_SET_HEAP } else { DESC_SET_SCALAR };

    let rhs_len = self.emit_load_collection_len(rhs_local);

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

      self.emit_slot_addr(rhs_local, i_tmp, 3);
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

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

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

    let lhs_len = self.emit_load_collection_len(lhs_local);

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

      self.emit_slot_addr(lhs_local, i_tmp, 3);
      self.emit_load_slot(16, elem_val_ty);
      self.emit(Instruction::LocalSet(cur_elem));

      self.emit_set_find_index_with_depth(rhs_local, cur_elem, elem_ty, 0)?;
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        if elem_is_heap {
          self.emit_rc_dup(cur_elem);
        }
        self.emit_slot_addr(dst, out_len, 3);
        self.emit(Instruction::LocalGet(cur_elem));
        self.emit_store_slot(16, elem_val_ty);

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

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(out_len));
    self.emit(Instruction::I32Store(mem_i32(8)));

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

      self.emit_slot_addr(set_tmp, i_tmp, 3);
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
      self.emit(Instruction::LocalGet(set_tmp));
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

      self.emit_rc_drop(set_tmp);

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
