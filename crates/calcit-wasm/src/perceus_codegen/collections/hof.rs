//! Higher-order `List` and collection combinator lowering helpers for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  fn extract_inlineable_hof_lambda(
    &self,
    fn_expr: &PerceusExpr,
    expected_params: &[ValType],
    expected_ret: ValType,
  ) -> Option<&'a PerceusFn> {
    let PerceusExprKind::Lambda { captures, func } = &fn_expr.kind else {
      return None;
    };
    let func_ptr = std::ptr::from_ref(func.as_ref()) as usize;
    let &lambda_idx = self.registry.lambda_by_ptr.get(&func_ptr)?;
    let entry = &self.registry.lambdas[lambda_idx];
    let reg_func = &entry.func;
    let c_layout = &self.registry.closures[entry.closure_layout_idx];
    if reg_func.rest_param.is_some()
      || reg_func.params.len() != expected_params.len()
      || reg_func.body.is_empty()
      || reg_func.body.iter().any(super::super::expr_contains_recur)
      || wasm_val_type(reg_func.return_ty.as_ref()) != expected_ret
      || c_layout.has_heap_captures()
      || captures.len() != entry.captures.len()
      || captures.len() != c_layout.captures.len()
    {
      return None;
    }
    for (p, &exp_vt) in reg_func.params.iter().zip(expected_params.iter()) {
      if wasm_val_type(p.ty.as_ref()) != exp_vt {
        return None;
      }
    }
    for (cap, ((_, cap_vt, cap_eff), &(_, cap_own))) in captures.iter().zip(entry.captures.iter().zip(c_layout.captures.iter())) {
      if !cap_own.is_scalar() || !cap.ownership.is_scalar() || !effective_ownership(cap.ownership, cap_eff.as_ref()).is_scalar() {
        return None;
      }
      let cap_local = cap.local();
      if reg_func.params.iter().any(|p| p.local() == cap_local) {
        return None;
      }
      let available = if self.lookup_native_local(&cap_local).is_some() {
        *cap_vt == ValType::F64
      } else if let Ok(wasm_idx) = self.lookup_local(&cap_local) {
        self.local_wasm_type(wasm_idx) == *cap_vt
      } else {
        false
      };
      if !available {
        return None;
      }
    }
    Some(reg_func)
  }

  fn emit_inlined_hof_lambda_call(&mut self, func: &PerceusFn, arg_locals: &[(u32, ValType)]) -> Result<(), PerceusCodegenError> {
    for (param, &(src_local, vt)) in func.params.iter().zip(arg_locals.iter()) {
      let bound_idx = self.bind_local_typed(param.local(), vt, param.ty.clone());
      self.emit(Instruction::LocalGet(src_local));
      self.emit(Instruction::LocalSet(bound_idx));
    }
    let res = self.emit_sequence(&func.body);
    for param in func.params.iter().rev() {
      self.unbind_local(&param.local());
    }
    res
  }

  pub(in crate::perceus_codegen) fn emit_list_map(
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

    let inline_fn = self.extract_inlineable_hof_lambda(fn_expr, &[in_val_ty], out_val_ty);
    let fn_tmp = if inline_fn.is_none() {
      self.emit_expr(fn_expr)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    } else {
      None
    };

    let len_tmp = self.emit_load_collection_len(xs_tmp);

    let sig_idx = if fn_tmp.is_some() {
      Some(self.intern_sig(vec![ValType::I32, in_val_ty], vec![out_val_ty]))
    } else {
      None
    };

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
        self.emit_slot_addr(xs_tmp, i_tmp, 3);
        self.emit_load_slot(16, in_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        // Transfer xs[i]'s 1 owned reference directly into callback without $rc_dup,
        // enabling in-place reuse inside callback when the element itself has rc == 1.
        if let Some(func) = inline_fn {
          self.emit_inlined_hof_lambda_call(func, &[(elem_tmp, in_val_ty)])?;
        } else {
          let fn_tmp = fn_tmp.expect("closure local");
          self.emit_rc_dup(fn_tmp);
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::CallIndirect {
            type_index: sig_idx.expect("sig_idx"),
            table_index: 0,
          });
        }
        let mapped_tmp = self.alloc_local(out_val_ty);
        self.emit(Instruction::LocalSet(mapped_tmp));

        self.emit_slot_addr(xs_tmp, i_tmp, 3);
        self.emit(Instruction::LocalGet(mapped_tmp));
        self.emit_store_slot(16, out_val_ty);

        self.emit_inc_i32(i_tmp);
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

      if let Some(fn_tmp) = fn_tmp {
        self.emit_rc_drop(fn_tmp);
      }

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
        self.emit_slot_addr(xs_tmp, i_tmp, 3);
        self.emit_load_slot(16, in_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        if in_is_heap {
          self.emit_rc_dup(elem_tmp);
        }
        if let Some(func) = inline_fn {
          self.emit_inlined_hof_lambda_call(func, &[(elem_tmp, in_val_ty)])?;
        } else {
          let fn_tmp = fn_tmp.expect("closure local");
          self.emit_rc_dup(fn_tmp);
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::CallIndirect {
            type_index: sig_idx.expect("sig_idx"),
            table_index: 0,
          });
        }
        let mapped_tmp = self.alloc_local(out_val_ty);
        self.emit(Instruction::LocalSet(mapped_tmp));

        self.emit_slot_addr(dst_tmp, i_tmp, 3);
        self.emit(Instruction::LocalGet(mapped_tmp));
        self.emit_store_slot(16, out_val_ty);

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      if let Some(fn_tmp) = fn_tmp {
        self.emit_rc_drop(fn_tmp);
      }
      self.emit_rc_drop(xs_tmp);
      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_filter(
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

    let inline_fn = self.extract_inlineable_hof_lambda(fn_expr, &[elem_val_ty], ValType::I32);
    let fn_tmp = if inline_fn.is_none() {
      self.emit_expr(fn_expr)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    } else {
      None
    };

    let sig_idx = if fn_tmp.is_some() {
      Some(self.intern_sig(vec![ValType::I32, elem_val_ty], vec![ValType::I32]))
    } else {
      None
    };

    if is_set {
      let dst_tmp = self.emit_alloc_empty_hamt(desc_id);
      let cursor = self.alloc_local(ValType::I32);
      let ep = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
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

        let elem_tmp = self.alloc_local(elem_val_ty);
        self.emit(Instruction::LocalGet(ep));
        self.emit_load_slot(0, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        if elem_is_heap {
          self.emit_rc_dup(elem_tmp);
        }
        if let Some(func) = inline_fn {
          self.emit_inlined_hof_lambda_call(func, &[(elem_tmp, elem_val_ty)])?;
        } else {
          let fn_tmp = fn_tmp.expect("closure local");
          self.emit_rc_dup(fn_tmp);
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::CallIndirect {
            type_index: sig_idx.expect("sig_idx"),
            table_index: 0,
          });
        }

        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          if elem_is_heap {
            self.emit_rc_dup(elem_tmp);
          }
          self.emit(Instruction::LocalGet(dst_tmp));
          self.emit(Instruction::I32Const(desc_id));
          self.emit_push_slot_i64(elem_tmp, elem_val_ty);
          self.emit(Instruction::LocalGet(ep));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalGet(ep));
          self.emit(Instruction::I32Load(mem_i32(12)));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::Call(FN_HAMT_SET_INCLUDE));
          self.emit(Instruction::LocalSet(dst_tmp));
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
      if let Some(fn_tmp) = fn_tmp {
        self.emit_rc_drop(fn_tmp);
      }
      self.emit_rc_drop(xs_tmp);
      self.emit(Instruction::LocalGet(dst_tmp));
      return Ok(());
    }

    let len_tmp = self.emit_load_collection_len(xs_tmp);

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
        self.emit_slot_addr(xs_tmp, i_tmp, 3);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        if elem_is_heap {
          self.emit_rc_dup(elem_tmp);
        }
        if let Some(func) = inline_fn {
          self.emit_inlined_hof_lambda_call(func, &[(elem_tmp, elem_val_ty)])?;
        } else {
          let fn_tmp = fn_tmp.expect("closure local");
          self.emit_rc_dup(fn_tmp);
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::CallIndirect {
            type_index: sig_idx.expect("sig_idx"),
            table_index: 0,
          });
        }

        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit_slot_addr(xs_tmp, out_len, 3);
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit_store_slot(16, elem_val_ty);

          self.emit_inc_i32(out_len);
        }
        self.emit(Instruction::Else);
        {
          if elem_is_heap {
            self.emit_rc_drop(elem_tmp);
          }
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(out_len));
      self.emit(Instruction::I32Store(mem_i32(8)));

      if let Some(fn_tmp) = fn_tmp {
        self.emit_rc_drop(fn_tmp);
      }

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
        self.emit_slot_addr(xs_tmp, i_tmp, 3);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        if elem_is_heap {
          self.emit_rc_dup(elem_tmp);
        }
        if let Some(func) = inline_fn {
          self.emit_inlined_hof_lambda_call(func, &[(elem_tmp, elem_val_ty)])?;
        } else {
          let fn_tmp = fn_tmp.expect("closure local");
          self.emit_rc_dup(fn_tmp);
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::CallIndirect {
            type_index: sig_idx.expect("sig_idx"),
            table_index: 0,
          });
        }

        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          if elem_is_heap {
            self.emit_rc_dup(elem_tmp);
          }
          self.emit_slot_addr(dst_tmp, out_len, 3);
          self.emit(Instruction::LocalGet(elem_tmp));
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

      self.emit(Instruction::LocalGet(dst_tmp));
      self.emit(Instruction::LocalGet(out_len));
      self.emit(Instruction::I32Store(mem_i32(8)));

      if let Some(fn_tmp) = fn_tmp {
        self.emit_rc_drop(fn_tmp);
      }
      self.emit_rc_drop(xs_tmp);
      self.emit(Instruction::LocalGet(dst_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_foldl(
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

    let is_set = extract_list_elem_type(xs_eff.as_ref()).is_none() && extract_set_elem_type(xs_eff.as_ref()).is_some();
    let raw_elem = extract_list_elem_type(xs_eff.as_ref())
      .or_else(|| extract_set_elem_type(xs_eff.as_ref()))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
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

    let inline_fn = self.extract_inlineable_hof_lambda(fn_expr, &[acc_val_ty, elem_val_ty], acc_val_ty);
    let fn_tmp = if inline_fn.is_none() {
      self.emit_expr(fn_expr)?;
      let tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalSet(tmp));
      Some(tmp)
    } else {
      None
    };

    let sig_idx = if fn_tmp.is_some() {
      Some(self.intern_sig(vec![ValType::I32, acc_val_ty, elem_val_ty], vec![acc_val_ty]))
    } else {
      None
    };
    if is_set {
      let cursor = self.alloc_local(ValType::I32);
      let ep = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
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

        let elem_tmp = self.alloc_local(elem_val_ty);
        self.emit(Instruction::LocalGet(ep));
        self.emit_load_slot(0, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        if elem_is_heap {
          self.emit_rc_dup(elem_tmp);
        }
        if let Some(func) = inline_fn {
          self.emit_inlined_hof_lambda_call(func, &[(acc_tmp, acc_val_ty), (elem_tmp, elem_val_ty)])?;
        } else {
          let fn_tmp = fn_tmp.expect("closure local");
          self.emit_rc_dup(fn_tmp);
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::LocalGet(acc_tmp));
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::CallIndirect {
            type_index: sig_idx.expect("sig_idx"),
            table_index: 0,
          });
        }
        self.emit(Instruction::LocalSet(acc_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::Call(FN_FREE));
    } else {
      let len_tmp = self.emit_load_collection_len(xs_tmp);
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
        self.emit_slot_addr(xs_tmp, i_tmp, 3);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));

        if elem_is_heap {
          self.emit_rc_dup(elem_tmp);
        }
        if let Some(func) = inline_fn {
          self.emit_inlined_hof_lambda_call(func, &[(acc_tmp, acc_val_ty), (elem_tmp, elem_val_ty)])?;
        } else {
          let fn_tmp = fn_tmp.expect("closure local");
          self.emit_rc_dup(fn_tmp);
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::LocalGet(acc_tmp));
          self.emit(Instruction::LocalGet(elem_tmp));
          self.emit(Instruction::LocalGet(fn_tmp));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::CallIndirect {
            type_index: sig_idx.expect("sig_idx"),
            table_index: 0,
          });
        }
        self.emit(Instruction::LocalSet(acc_tmp));

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }

    if let Some(fn_tmp) = fn_tmp {
      self.emit_rc_drop(fn_tmp);
    }
    self.emit_rc_drop(xs_tmp);
    self.emit(Instruction::LocalGet(acc_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_find(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
    index_only: bool,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();
    let is_set = extract_list_elem_type(xs_eff.as_ref()).is_none() && extract_set_elem_type(xs_eff.as_ref()).is_some();
    let raw_elem = extract_list_elem_type(xs_eff.as_ref())
      .or_else(|| extract_set_elem_type(xs_eff.as_ref()))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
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

    let sig_idx = self.intern_sig(vec![ValType::I32, elem_val_ty], vec![ValType::I32]);
    let i_tmp = self.alloc_local(ValType::I32);
    let found_idx = self.alloc_local(ValType::I32);
    let found_ep = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(i_tmp));
    self.emit(Instruction::I32Const(-1));
    self.emit(Instruction::LocalSet(found_idx));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(found_ep));

    if is_set {
      let cursor = self.alloc_local(ValType::I32);
      let ep = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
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

        let elem_tmp = self.alloc_local(elem_val_ty);
        self.emit(Instruction::LocalGet(ep));
        self.emit_load_slot(0, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));
        if elem_is_heap {
          self.emit_rc_dup(elem_tmp);
        }
        self.emit_rc_dup(fn_tmp);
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
        self.emit(Instruction::LocalGet(ep));
        self.emit(Instruction::LocalSet(found_ep));
        self.emit(Instruction::Br(2));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::Call(FN_FREE));
    } else {
      let len_tmp = self.emit_load_collection_len(xs_tmp);
      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(i_tmp));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32GeU);
        self.emit(Instruction::BrIf(1));

        let elem_tmp = self.alloc_local(elem_val_ty);
        self.emit_slot_addr(xs_tmp, i_tmp, 3);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));
        if elem_is_heap {
          self.emit_rc_dup(elem_tmp);
        }
        self.emit_rc_dup(fn_tmp);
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

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }

    self.emit_rc_drop(fn_tmp);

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
        if is_set {
          self.emit(Instruction::LocalGet(found_ep));
          self.emit_load_slot(0, elem_val_ty);
        } else {
          self.emit_slot_addr(xs_tmp, found_idx, 3);
          self.emit_load_slot(16, elem_val_ty);
        }
        self.emit(Instruction::LocalSet(hit));
        if elem_is_heap {
          self.emit_rc_dup(hit);
        }
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::LocalGet(hit));
        self.emit_store_slot(EnumLayout::payload_offset(0), elem_val_ty);
      }
      self.emit_rc_drop(xs_tmp);
      self.emit(Instruction::LocalGet(ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit_rc_drop(xs_tmp);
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

  pub(in crate::perceus_codegen) fn emit_list_map_indexed(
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

    let len_tmp = self.emit_load_collection_len(xs_tmp);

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
      self.emit_slot_addr(xs_tmp, i_tmp, 3);
      self.emit_load_slot(16, in_val_ty);
      self.emit(Instruction::LocalSet(elem_tmp));
      if in_is_heap {
        self.emit_rc_dup(elem_tmp);
      }

      self.emit_rc_dup(fn_tmp);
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

      self.emit_slot_addr(dst, i_tmp, 3);
      self.emit(Instruction::LocalGet(mapped));
      self.emit_store_slot(16, out_val_ty);

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(xs_tmp);
    self.emit_rc_drop(fn_tmp);
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  fn emit_hamt_map_entry_pair(
    &mut self,
    ep_local: u32,
    kt: &CalcitTypeAnnotation,
    vt: &CalcitTypeAnnotation,
    elem_ty: &CalcitTypeAnnotation,
  ) -> u32 {
    let k_vt = wasm_val_type(kt);
    let v_vt = wasm_val_type(vt);
    let k_heap = classify_ownership(kt).is_heap_managed() && k_vt == ValType::I32;
    let v_heap = classify_ownership(vt).is_heap_managed() && v_vt == ValType::I32;
    let k_tmp = self.alloc_local(k_vt);
    let v_tmp = self.alloc_local(v_vt);
    self.emit(Instruction::LocalGet(ep_local));
    self.emit_load_slot(0, k_vt);
    self.emit(Instruction::LocalSet(k_tmp));
    if k_heap {
      self.emit_rc_dup(k_tmp);
    }
    self.emit(Instruction::LocalGet(ep_local));
    self.emit_load_slot(8, v_vt);
    self.emit(Instruction::LocalSet(v_tmp));
    if v_heap {
      self.emit_rc_dup(v_tmp);
    }
    let pair_as_list = extract_list_elem_type(elem_ty).is_some();
    if !pair_as_list && let Ok(s_layout) = self.resolve_struct_layout(None, elem_ty, None) {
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
    }
  }

  pub(in crate::perceus_codegen) fn emit_list_each(
    &mut self,
    xs_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();
    let map_kv = extract_map_kv_types(xs_eff.as_ref());
    let is_set =
      map_kv.is_none() && extract_list_elem_type(xs_eff.as_ref()).is_none() && extract_set_elem_type(xs_eff.as_ref()).is_some();
    let raw_in_elem = extract_list_elem_type(xs_eff.as_ref())
      .or_else(|| extract_set_elem_type(xs_eff.as_ref()))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let in_elem_ty = if map_kv.is_some() {
      fn_sig.as_ref().and_then(|s| s.arg_types.first().cloned()).unwrap_or_else(|| {
        let (k, v) = map_kv.clone().unwrap();
        Arc::new(CalcitTypeAnnotation::Tuple(Arc::new(vec![k, v])))
      })
    } else if let Some(sig) = &fn_sig
      && let Some(p0) = sig.arg_types.first()
    {
      merge_type_evidence(&raw_in_elem, p0)
    } else {
      raw_in_elem
    };
    let in_val_ty = if map_kv.is_some() {
      ValType::I32
    } else {
      wasm_val_type(in_elem_ty.as_ref())
    };
    let in_is_heap = map_kv.is_some() || (classify_ownership(in_elem_ty.as_ref()).is_heap_managed() && in_val_ty == ValType::I32);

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

    let sig_idx = self.intern_sig(vec![ValType::I32, in_val_ty], vec![ret_val_ty]);
    if map_kv.is_some() || is_set {
      let cursor = self.alloc_local(ValType::I32);
      let ep = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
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

        let elem_tmp = self.alloc_local(in_val_ty);
        if let Some((ref kt, ref vt)) = map_kv {
          let pair_ptr = self.emit_hamt_map_entry_pair(ep, kt.as_ref(), vt.as_ref(), in_elem_ty.as_ref());
          self.emit(Instruction::LocalGet(pair_ptr));
          self.emit(Instruction::LocalSet(elem_tmp));
        } else {
          self.emit(Instruction::LocalGet(ep));
          self.emit_load_slot(0, in_val_ty);
          self.emit(Instruction::LocalSet(elem_tmp));
          if in_is_heap {
            self.emit_rc_dup(elem_tmp);
          }
        }
        self.emit_rc_dup(fn_tmp);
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

        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::Call(FN_FREE));
    } else {
      let len_tmp = self.emit_load_collection_len(xs_tmp);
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
        self.emit_slot_addr(xs_tmp, i_tmp, 3);
        self.emit_load_slot(16, in_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));
        if in_is_heap {
          self.emit_rc_dup(elem_tmp);
        }
        self.emit_rc_dup(fn_tmp);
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

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }

    self.emit_rc_drop(xs_tmp);
    self.emit_rc_drop(fn_tmp);
    self.emit(Instruction::I32Const(0));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_flat_map(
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

    let len_tmp = self.emit_load_collection_len(xs_tmp);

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
      self.emit_slot_addr(xs_tmp, i_tmp, 3);
      self.emit_load_slot(16, in_val_ty);
      self.emit(Instruction::LocalSet(elem_tmp));
      if in_is_heap {
        self.emit_rc_dup(elem_tmp);
      }

      self.emit_rc_dup(fn_tmp);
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
        self.emit_slot_addr(sub_ptr, j_tmp, 3);
        self.emit_load_slot(16, out_val_ty);
        self.emit(Instruction::LocalSet(item));
        if out_is_heap {
          self.emit_rc_dup(item);
        }

        let old_len = self.emit_load_collection_len(acc_ptr);
        self.emit(Instruction::LocalGet(acc_ptr));
        self.emit(Instruction::I32Const(out_desc_id));
        self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
        self.emit(Instruction::LocalSet(acc_ptr));
        self.emit_slot_addr(acc_ptr, old_len, 3);
        self.emit(Instruction::LocalGet(item));
        self.emit_store_slot(16, out_val_ty);
        self.emit(Instruction::LocalGet(acc_ptr));
        self.emit(Instruction::LocalGet(old_len));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Store(mem_i32(8)));

        self.emit_inc_i32(j_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit_rc_drop(sub_ptr);

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(xs_tmp);
    self.emit_rc_drop(fn_tmp);
    self.emit(Instruction::LocalGet(acc_ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_collection_min_max(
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

    let recv_eff = self.effective_type(recv_expr);
    let is_set = extract_list_elem_type(recv_eff.as_ref()).is_none() && extract_set_elem_type(recv_eff.as_ref()).is_some();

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
      self.emit_rc_drop(r_tmp);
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
      if is_set {
        let cursor = self.alloc_local(ValType::I32);
        let ep = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit(Instruction::Call(FN_HAMT_ITER_INIT));
        self.emit(Instruction::LocalTee(cursor));
        self.emit(Instruction::Call(FN_HAMT_ITER_NEXT));
        self.emit(Instruction::F64Load(mem_f64(0)));
        self.emit(Instruction::LocalSet(best));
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
          self.emit(Instruction::F64Load(mem_f64(0)));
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

          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit(Instruction::LocalGet(cursor));
        self.emit(Instruction::Call(FN_FREE));
      } else {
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

          self.emit_slot_addr(r_tmp, i_tmp, 3);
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

          self.emit_inc_i32(i_tmp);
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
      }

      self.emit_rc_drop(r_tmp);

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

  pub(in crate::perceus_codegen) fn emit_collection_every_or_any(
    &mut self,
    xs_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
    is_every: bool,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();
    let map_kv = extract_map_kv_types(xs_eff.as_ref());
    let is_set =
      map_kv.is_none() && extract_list_elem_type(xs_eff.as_ref()).is_none() && extract_set_elem_type(xs_eff.as_ref()).is_some();
    let is_hamt = map_kv.is_some() || is_set;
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

    let sig_idx = self.intern_sig(vec![ValType::I32, elem_vt], vec![ValType::I32]);
    let res_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(i32::from(is_every)));
    self.emit(Instruction::LocalSet(res_tmp));

    if is_hamt {
      let cursor = self.alloc_local(ValType::I32);
      let ep = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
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

        let elem_tmp = self.alloc_local(elem_vt);
        if let Some((ref kt, ref vt)) = map_kv {
          let pair_ptr = self.emit_hamt_map_entry_pair(ep, kt.as_ref(), vt.as_ref(), elem_ty.as_ref());
          self.emit(Instruction::LocalGet(pair_ptr));
          self.emit(Instruction::LocalSet(elem_tmp));
        } else {
          self.emit(Instruction::LocalGet(ep));
          self.emit_load_slot(0, elem_vt);
          self.emit(Instruction::LocalSet(elem_tmp));
          if elem_heap {
            self.emit_rc_dup(elem_tmp);
          }
        }

        self.emit_rc_dup(fn_tmp);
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

        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(cursor));
      self.emit(Instruction::Call(FN_FREE));
    } else {
      let len_tmp = self.emit_load_collection_len(xs_tmp);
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

        let elem_tmp = self.alloc_local(elem_vt);
        self.emit_slot_addr(xs_tmp, i_tmp, 3);
        self.emit_load_slot(16, elem_vt);
        self.emit(Instruction::LocalSet(elem_tmp));
        if elem_heap {
          self.emit_rc_dup(elem_tmp);
        }

        self.emit_rc_dup(fn_tmp);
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

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;
    }

    self.emit_rc_drop(fn_tmp);
    self.emit_rc_drop(xs_tmp);
    self.emit(Instruction::LocalGet(res_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_fold_shortcut(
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
    let is_set =
      map_kv.is_none() && extract_list_elem_type(xs_eff.as_ref()).is_none() && extract_set_elem_type(xs_eff.as_ref()).is_some();
    let is_hamt = map_kv.is_some() || is_set;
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

    let step_info = if let Some(sig) = &fn_sig
      && sig.return_type.extract_fold_step_inners().is_some()
    {
      let layout = self.resolve_enum_layout(None, sig.return_type.as_ref(), None)?;
      let stop_idx = layout
        .resolve_variant_index(&EdnTag::new("stop"), None)
        .ok_or_else(|| PerceusCodegenError::new(self.owner, "&fold-step missing `:stop` variant"))?;
      let continue_idx = layout
        .resolve_variant_index(&EdnTag::new("continue"), None)
        .ok_or_else(|| PerceusCodegenError::new(self.owner, "&fold-step missing `:continue` variant"))?;
      let continue_ty = layout.variants[continue_idx].payload_types.first().cloned();
      let stop_ty = layout.variants[stop_idx].payload_types.first().cloned();
      Some((stop_idx as i32, continue_ty, stop_ty))
    } else {
      None
    };

    // Keep accumulator type `A` and result/default type `R` strictly distinct so
    // WASM locals, loads, RC ops, and return block match each type independently.
    let mut acc_ty = init_eff;
    if let Some(sig) = &fn_sig
      && let Some(p0) = sig.arg_types.first()
    {
      acc_ty = merge_type_evidence(&acc_ty, p0);
    }
    if let Some((_, Some(ref cont_ty), _)) = step_info {
      acc_ty = merge_type_evidence(&acc_ty, cont_ty);
    }
    let acc_val_ty = wasm_val_type(acc_ty.as_ref());
    let acc_is_heap = classify_ownership(acc_ty.as_ref()).is_heap_managed() && acc_val_ty == ValType::I32;

    let mut ret_ty = merge_type_evidence(&Arc::new(expr_ty.clone()), &default_eff);
    if let Some((_, _, Some(ref stop_ty))) = step_info {
      ret_ty = merge_type_evidence(&ret_ty, stop_ty);
    }
    let ret_val_ty = wasm_val_type(ret_ty.as_ref());
    let ret_is_heap = classify_ownership(ret_ty.as_ref()).is_heap_managed() && ret_val_ty == ValType::I32;

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(init_expr)?;
    let acc_tmp = self.alloc_local(acc_val_ty);
    self.emit(Instruction::LocalSet(acc_tmp));

    self.emit_expr(default_expr)?;
    let default_tmp = self.alloc_local(ret_val_ty);
    self.emit(Instruction::LocalSet(default_tmp));

    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.emit_load_collection_len(xs_tmp);

    let sig_idx = self.intern_sig(vec![ValType::I32, acc_val_ty, elem_val_ty], vec![ValType::I32]);
    let i_tmp = self.alloc_local(ValType::I32);
    let broke_tmp = self.alloc_local(ValType::I32);
    let out_tmp = self.alloc_local(ret_val_ty);
    let hamt_aux = if is_hamt {
      let aux = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
      if reverse {
        self.emit(Instruction::Call(FN_HAMT_COLLECT_ENTRIES));
      } else {
        self.emit(Instruction::Call(FN_HAMT_ITER_INIT));
      }
      self.emit(Instruction::LocalSet(aux));
      Some(aux)
    } else {
      None
    };
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(broke_tmp));
    if reverse {
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::LocalSet(i_tmp));
    } else if !is_hamt {
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(i_tmp));
    }

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      let ep_opt = if is_hamt {
        let ep = self.alloc_local(ValType::I32);
        let aux = hamt_aux.expect("hamt_aux");
        if reverse {
          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::I32Eqz);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(i_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Sub);
          self.emit(Instruction::LocalSet(i_tmp));
          self.emit_slot_addr(aux, i_tmp, 2);
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalSet(ep));
        } else {
          self.emit(Instruction::LocalGet(aux));
          self.emit(Instruction::Call(FN_HAMT_ITER_NEXT));
          self.emit(Instruction::LocalTee(ep));
          self.emit(Instruction::I32Eqz);
          self.emit(Instruction::BrIf(1));
        }
        Some(ep)
      } else {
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
        None
      };

      let elem_tmp = self.alloc_local(elem_val_ty);
      if let Some((ref kt, ref vt)) = map_kv {
        let ep = ep_opt.expect("hamt ep");
        let pair_ptr = self.emit_hamt_map_entry_pair(ep, kt.as_ref(), vt.as_ref(), elem_ty.as_ref());
        self.emit(Instruction::LocalGet(pair_ptr));
        self.emit(Instruction::LocalSet(elem_tmp));
      } else if let Some(ep) = ep_opt {
        self.emit(Instruction::LocalGet(ep));
        self.emit_load_slot(0, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));
        if elem_is_heap {
          self.emit_rc_dup(elem_tmp);
        }
      } else {
        self.emit_slot_addr(xs_tmp, i_tmp, 3);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(elem_tmp));
        if elem_is_heap {
          self.emit_rc_dup(elem_tmp);
        }
      }

      self.emit_rc_dup(fn_tmp);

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

      // Nominal `&fold-step`: offset 8 = variant index, payload 0 = `EnumLayout::payload_offset(0)` (16).
      // Legacy `DESC_ANON_ENUM`: offset 8 = Bool tag (bit 0 = 0/1), payload 0 = offset 24.
      let (flag_tmp, payload_offset) = if let Some((stop_idx, _, _)) = step_info {
        let flag = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(res_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Const(stop_idx));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::LocalSet(flag));
        (flag, EnumLayout::payload_offset(0))
      } else {
        let flag = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(res_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32And);
        self.emit(Instruction::LocalSet(flag));
        (flag, 24)
      };

      self.emit(Instruction::LocalGet(flag_tmp));
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        let stop_val = self.alloc_local(ret_val_ty);
        self.emit(Instruction::LocalGet(res_ptr));
        self.emit_load_slot(payload_offset, ret_val_ty);
        self.emit(Instruction::LocalSet(stop_val));
        if ret_is_heap {
          self.emit_rc_dup(stop_val);
        }
        self.emit_rc_drop(res_ptr);
        self.emit(Instruction::LocalGet(stop_val));
        self.emit(Instruction::LocalSet(out_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::LocalSet(broke_tmp));
        self.emit(Instruction::Br(2));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let next_acc = self.alloc_local(acc_val_ty);
      self.emit(Instruction::LocalGet(res_ptr));
      self.emit_load_slot(payload_offset, acc_val_ty);
      self.emit(Instruction::LocalSet(next_acc));
      if acc_is_heap {
        self.emit_rc_dup(next_acc);
      }
      self.emit_rc_drop(res_ptr);
      self.emit(Instruction::LocalGet(next_acc));
      self.emit(Instruction::LocalSet(acc_tmp));

      if !is_hamt && !reverse {
        self.emit_inc_i32(i_tmp);
      }
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    if let Some(aux) = hamt_aux {
      self.emit(Instruction::LocalGet(aux));
      self.emit(Instruction::Call(FN_FREE));
    }
    self.emit_rc_drop(fn_tmp);
    self.emit_rc_drop(xs_tmp);

    self.emit(Instruction::LocalGet(broke_tmp));
    self.emit(Instruction::If(BlockType::Result(ret_val_ty)));
    self.block_depth += 1;
    {
      if ret_is_heap {
        self.emit_rc_drop(default_tmp);
      }
      self.emit(Instruction::LocalGet(out_tmp));
    }
    self.emit(Instruction::Else);
    {
      if acc_is_heap {
        self.emit_rc_drop(acc_tmp);
      }
      self.emit(Instruction::LocalGet(default_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  /// Resolve key/value slot types and representation (`Tuple<K, V>` vs runtime-checked 2-element `List<E>`)
  /// for `&list:map-pair` and `&list:filter-pair`.
  fn resolve_list_pair_slots(
    &self,
    op_name: &str,
    pair_ty: &CalcitTypeAnnotation,
    fn_sig: Option<&calcit_core::calcit::CalcitFnTypeAnnotation>,
  ) -> Result<PairSlotLayout, PerceusCodegenError> {
    let owned_alias = unwrap_schema_alias(pair_ty);
    let unwrapped = owned_alias.as_deref().unwrap_or(pair_ty);
    let (raw_k, raw_v, is_tuple) = match unwrapped {
      CalcitTypeAnnotation::Tuple(slots) if slots.len() == 2 => (slots[0].clone(), slots[1].clone(), true),
      CalcitTypeAnnotation::List(inner) => (inner.clone(), inner.clone(), false),
      CalcitTypeAnnotation::Never => (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never), false),
      _ => {
        return Err(PerceusCodegenError::new(
          self.owner,
          format!("unsupported `{op_name}` element type `{pair_ty:?}` in Perceus RC WASM backend"),
        ));
      }
    };
    let k_ty = if let Some(sig) = fn_sig
      && let Some(p0) = sig.arg_types.first()
    {
      merge_type_evidence(&raw_k, p0)
    } else {
      raw_k
    };
    let v_ty = if let Some(sig) = fn_sig
      && let Some(p1) = sig.arg_types.get(1)
    {
      merge_type_evidence(&raw_v, p1)
    } else {
      raw_v
    };
    let k_val_ty = wasm_val_type(k_ty.as_ref());
    let v_val_ty = wasm_val_type(v_ty.as_ref());
    Ok(PairSlotLayout {
      is_tuple,
      k_val_ty,
      v_val_ty,
      k_is_heap: classify_ownership(k_ty.as_ref()).is_heap_managed() && k_val_ty == ValType::I32,
      v_is_heap: classify_ownership(v_ty.as_ref()).is_heap_managed() && v_val_ty == ValType::I32,
    })
  }

  fn emit_load_pair_slots(
    &mut self,
    pair_ptr: u32,
    pair_ty: &CalcitTypeAnnotation,
    slots: PairSlotLayout,
  ) -> Result<(u32, u32), PerceusCodegenError> {
    let (k_offset, v_offset) = if slots.is_tuple {
      let s_layout = self.resolve_struct_layout(None, pair_ty, None)?;
      (s_layout.field_offset(0), s_layout.field_offset(1))
    } else {
      let pair_len = self.emit_load_collection_len(pair_ptr);
      self.emit(Instruction::LocalGet(pair_len));
      self.emit(Instruction::I32Const(2));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Call(FN_LIST_BOUNDS_TRAP));
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;
      (16, 24)
    };
    let k_tmp = self.alloc_local(slots.k_val_ty);
    let v_tmp = self.alloc_local(slots.v_val_ty);
    self.emit(Instruction::LocalGet(pair_ptr));
    self.emit_load_slot(k_offset, slots.k_val_ty);
    self.emit(Instruction::LocalSet(k_tmp));
    self.emit(Instruction::LocalGet(pair_ptr));
    self.emit_load_slot(v_offset, slots.v_val_ty);
    self.emit(Instruction::LocalSet(v_tmp));
    if slots.k_is_heap {
      self.emit_rc_dup(k_tmp);
    }
    if slots.v_is_heap {
      self.emit_rc_dup(v_tmp);
    }
    Ok((k_tmp, v_tmp))
  }

  pub(in crate::perceus_codegen) fn emit_list_map_pair(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();
    let pair_ty = extract_list_elem_type(xs_eff.as_ref()).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let slots = self.resolve_list_pair_slots("&list:map-pair", pair_ty.as_ref(), fn_sig.as_deref())?;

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

    let len_tmp = self.emit_load_collection_len(xs_tmp);
    let dst_tmp = self.emit_alloc_list_of_len(len_tmp, out_desc_id);
    let sig_idx = self.intern_sig(vec![ValType::I32, slots.k_val_ty, slots.v_val_ty], vec![out_val_ty]);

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
      self.emit_slot_addr(xs_tmp, i_tmp, 3);
      self.emit_load_slot(16, ValType::I32);
      self.emit(Instruction::LocalSet(pair_ptr));

      let (k_tmp, v_tmp) = self.emit_load_pair_slots(pair_ptr, pair_ty.as_ref(), slots)?;
      self.emit_rc_dup(fn_tmp);
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(k_tmp));
      self.emit(Instruction::LocalGet(v_tmp));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      let mapped_tmp = self.alloc_local(out_val_ty);
      self.emit(Instruction::LocalSet(mapped_tmp));

      self.emit_slot_addr(dst_tmp, i_tmp, 3);
      self.emit(Instruction::LocalGet(mapped_tmp));
      self.emit_store_slot(16, out_val_ty);

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(fn_tmp);
    self.emit_rc_drop(xs_tmp);
    self.emit(Instruction::LocalGet(dst_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_list_filter_pair(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    xs_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let xs_eff = self.effective_type(xs_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();
    let pair_ty = extract_list_elem_type(xs_eff.as_ref())
      .or_else(|| extract_list_elem_type(expr_ty))
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let slots = self.resolve_list_pair_slots("&list:filter-pair", pair_ty.as_ref(), fn_sig.as_deref())?;
    let desc_id = DESC_LIST_HEAP;

    self.emit_expr(xs_expr)?;
    let xs_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(xs_tmp));

    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(fn_tmp));

    let len_tmp = self.emit_load_collection_len(xs_tmp);
    let dst_tmp = self.emit_alloc_list_of_len(len_tmp, desc_id);
    let sig_idx = self.intern_sig(vec![ValType::I32, slots.k_val_ty, slots.v_val_ty], vec![ValType::I32]);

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

      let pair_ptr = self.alloc_local(ValType::I32);
      self.emit_slot_addr(xs_tmp, i_tmp, 3);
      self.emit_load_slot(16, ValType::I32);
      self.emit(Instruction::LocalSet(pair_ptr));

      let (k_tmp, v_tmp) = self.emit_load_pair_slots(pair_ptr, pair_ty.as_ref(), slots)?;
      self.emit_rc_dup(fn_tmp);
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(k_tmp));
      self.emit(Instruction::LocalGet(v_tmp));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });

      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit_rc_dup(pair_ptr);
        self.emit_slot_addr(dst_tmp, out_len, 3);
        self.emit(Instruction::LocalGet(pair_ptr));
        self.emit_store_slot(16, ValType::I32);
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
    self.emit_rc_drop(xs_tmp);
    self.emit(Instruction::LocalGet(dst_tmp));
    Ok(())
  }
}

#[derive(Clone, Copy)]
struct PairSlotLayout {
  is_tuple: bool,
  k_val_ty: ValType,
  v_val_ty: ValType,
  k_is_heap: bool,
  v_is_heap: bool,
}

#[cfg(test)]
mod tests {
  use super::*;
  use calcit_core::call_stack::CallStackList;
  use calcit_core::program;
  use calcit_core::runner::preprocess;
  use calcit_core::typed_ir::lower_compiled_program;
  use wasmtime::{Engine, Instance, Module as WasmModule, Store};

  struct HofRunMetrics {
    result: f64,
    live_allocs: i32,
    total_allocs: i32,
    wasm_bytes: Vec<u8>,
  }

  fn compile_and_run_hof_f64(body_code: &str) -> HofRunMetrics {
    let _guard = program::lock_program_test_state();
    let snap_text = format!(
      r#"{{}} (:package |app)
  :entries $ {{}} $ :default
    {{}} (:description |) (:init-fn 'app.main/main!) (:mode :native) (:reload-fn 'app.main/main!)
      :feature-policy $ {{}}
      :modules $ []
      :type-slots $ {{}}
  :files $ {{}} $ 'app.main
    %{{}} 'FileEntry
      :defs $ {{}}
        'main! $ %{{}} 'CodeEntry (:doc |)
          :code $ quote $ defn main! ()
{body_code}
          :examples $ []
          :schema $ quote $ Fn (-> Number)
      :ns $ %{{}} 'NsEntry (:doc |)
        :code $ quote $ ns app.main
"#
    );
    let edn = cirru_edn::parse(&snap_text).expect("parse snapshot");
    let mut snap = calcit_core::snapshot::load_snapshot_data(&edn, "calcit.cirru").expect("load snapshot");
    let core = calcit_core::load_core_snapshot().expect("load core snapshot");
    for (core_ns, file) in core.files {
      snap.files.entry(core_ns).or_insert(file);
    }
    let project_ns: HashSet<String> = HashSet::from(["app.main".to_owned()]);
    preprocess::set_project_namespaces(&project_ns);
    {
      let mut data = program::PROGRAM_CODE_DATA.write().expect("write program data");
      *data = program::extract_program_data(&snap).expect("extract program data");
    }
    let core_warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled(
      calcit_core::calcit::CORE_NS,
      calcit_core::calcit::BUILTIN_IMPLS_ENTRY,
      &core_warnings,
      &CallStackList::default(),
    )
    .expect("bootstrap core impls");
    let warnings = RefCell::new(vec![]);
    preprocess::ensure_ns_def_compiled("app.main", "main!", &warnings, &CallStackList::default()).expect("preprocess app.main/main!");
    let compiled = program::clone_compiled_program_snapshot().expect("clone compiled snapshot");
    let typed = lower_compiled_program(&compiled, Some(&project_ns)).expect("lower to Typed Core IR");
    let wasm_bytes = emit_perceus_wasm_module(
      &typed,
      &PerceusWasmOptions {
        entry: Some(("app.main".to_owned(), "main!".to_owned())),
        ..Default::default()
      },
    )
    .expect("emit perceus wasm");

    let engine = Engine::default();
    let module = WasmModule::new(&engine, &wasm_bytes).expect("compile wasm");
    let mut store = Store::new(&engine, ());
    let instance = Instance::new(&mut store, &module, &[]).expect("instantiate wasm");
    let result = instance
      .get_typed_func::<(), f64>(&mut store, "main")
      .expect("get main")
      .call(&mut store, ())
      .expect("call main");
    let live_allocs = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_live_allocs")
      .expect("get __perceus_live_allocs")
      .call(&mut store, ())
      .expect("call __perceus_live_allocs");
    let total_allocs = instance
      .get_typed_func::<(), i32>(&mut store, "__perceus_total_allocs")
      .expect("get __perceus_total_allocs")
      .call(&mut store, ())
      .expect("call __perceus_total_allocs");
    HofRunMetrics {
      result,
      live_allocs,
      total_allocs,
      wasm_bytes,
    }
  }

  fn count_call_indirect_in_fn(wasm_bytes: &[u8], fn_name: &str) -> usize {
    let mut import_count = 0u32;
    let mut func_names: HashMap<u32, String> = HashMap::new();
    let mut indirect_counts: HashMap<u32, usize> = HashMap::new();
    let mut defined_idx = 0u32;
    for payload in wasmparser::Parser::new(0).parse_all(wasm_bytes) {
      match payload.expect("parse wasm") {
        wasmparser::Payload::ImportSection(reader) => {
          for imp in reader.into_imports() {
            if matches!(imp.expect("import").ty, wasmparser::TypeRef::Func(_)) {
              import_count += 1;
            }
          }
        }
        wasmparser::Payload::CodeSectionEntry(body) => {
          let func_idx = import_count + defined_idx;
          defined_idx += 1;
          let mut count = 0usize;
          for op in body.get_operators_reader().expect("ops") {
            if matches!(op.expect("op"), wasmparser::Operator::CallIndirect { .. }) {
              count += 1;
            }
          }
          indirect_counts.insert(func_idx, count);
        }
        wasmparser::Payload::CustomSection(sec) if sec.name() == "name" => {
          let reader = wasmparser::NameSectionReader::new(wasmparser::BinaryReader::new(sec.data(), 0));
          for name in reader {
            if let wasmparser::Name::Function(map) = name.expect("name entry") {
              for naming in map {
                let naming = naming.expect("func naming");
                func_names.insert(naming.index, naming.name.to_owned());
              }
            }
          }
        }
        _ => {}
      }
    }
    let target_idx = func_names
      .iter()
      .find(|(_, name)| name.as_str() == fn_name)
      .map(|(&idx, _)| idx)
      .unwrap_or_else(|| panic!("function `{fn_name}` not found in name section"));
    *indirect_counts.get(&target_idx).expect("target function body")
  }

  #[test]
  fn inlines_scalar_capturing_lambdas_in_map_filter_foldl_without_closure_alloc() {
    let metrics = compile_and_run_hof_f64(
      r#"            let
                threshold 2
                scale 3
                add-bonus? true
                mode :boost
                xs $ [] 1 2 3 4 5
              foldl
                map
                  filter xs $ fn (x) (> x threshold)
                  fn (y)
                    let
                        base (* y scale)
                      if (and add-bonus? (= mode :boost)) (+ base 1) base
                , 0
                fn (acc v) (+ acc v)"#,
    );
    // Kept: [3 4 5] -> mapped: [10 13 16] -> sum = 39.
    assert_eq!(metrics.result, 39.0);
    assert_eq!(metrics.live_allocs, 0);
    assert_eq!(
      metrics.total_allocs, 1,
      "only the input list should be allocated (zero closures, zero intermediate lists)"
    );
    assert_eq!(
      count_call_indirect_in_fn(&metrics.wasm_bytes, "app.main/main!"),
      0,
      "scalar-capturing HOF lambdas must inline with zero call_indirect"
    );
  }

  #[test]
  fn heap_capturing_hof_lambda_falls_back_cleanly_with_zero_leaks() {
    let metrics = compile_and_run_hof_f64(
      r#"            let
                prefix $ str |pre- |-
                xs $ [] |a |bb |ccc
              foldl xs 0 $ fn (acc s) (+ acc (count (str prefix s)))"#,
    );
    // prefix len = 5 -> (5+1) + (5+2) + (5+3) = 21.
    assert_eq!(metrics.result, 21.0);
    assert_eq!(metrics.live_allocs, 0);
  }
}
