//! Variadic `&apply-proc` lowering for [`FnCodegen`].

use super::super::*;

impl<'a> FnCodegen<'a> {
  pub(super) fn emit_apply_proc(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    name: &str,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let proc_name = args.first().and_then(|a| match &a.kind {
      PerceusExprKind::Literal(TypedLiteral::Str(s)) => Some(s.as_ref()),
      _ => None,
    });
    match proc_name {
      Some("&list:concat") if args.len() >= 2 => {
        let out_elem = extract_list_elem_type(expr_ty).unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
        let elem_vt = wasm_val_type(out_elem.as_ref());
        let elem_heap = classify_ownership(out_elem.as_ref()).is_heap_managed() && elem_vt == ValType::I32;
        let desc_id = if elem_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let zero = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(zero));
        let acc = self.emit_alloc_list_of_len(zero, desc_id);

        // Append fixed list args `args[1..args.len()-1]`, then iterate tail `List<List<T>>` at `args[args.len()-1]`.
        let append_one_list = |cg: &mut Self, list_local: u32, acc_local: u32| {
          let l_len = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::LocalGet(list_local));
          cg.emit(Instruction::I32Load(mem_i32(8)));
          cg.emit(Instruction::LocalSet(l_len));
          let j = cg.alloc_local(ValType::I32);
          let ev = cg.alloc_local(elem_vt);
          cg.emit(Instruction::I32Const(0));
          cg.emit(Instruction::LocalSet(j));
          cg.emit(Instruction::Block(BlockType::Empty));
          cg.emit(Instruction::Loop(BlockType::Empty));
          cg.block_depth += 2;
          {
            cg.emit(Instruction::LocalGet(j));
            cg.emit(Instruction::LocalGet(l_len));
            cg.emit(Instruction::I32GeU);
            cg.emit(Instruction::BrIf(1));
            cg.emit(Instruction::LocalGet(list_local));
            cg.emit(Instruction::LocalGet(j));
            cg.emit(Instruction::I32Const(3));
            cg.emit(Instruction::I32Shl);
            cg.emit(Instruction::I32Add);
            cg.emit_load_slot(16, elem_vt);
            cg.emit(Instruction::LocalSet(ev));
            if elem_heap {
              cg.emit(Instruction::LocalGet(ev));
              cg.emit(Instruction::Call(FN_RC_DUP));
            }
            let old_len = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::LocalGet(acc_local));
            cg.emit(Instruction::I32Load(mem_i32(8)));
            cg.emit(Instruction::LocalSet(old_len));
            cg.emit(Instruction::LocalGet(acc_local));
            cg.emit(Instruction::I32Const(desc_id));
            cg.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
            cg.emit(Instruction::LocalTee(acc_local));
            cg.emit(Instruction::LocalGet(old_len));
            cg.emit(Instruction::I32Const(3));
            cg.emit(Instruction::I32Shl);
            cg.emit(Instruction::I32Add);
            cg.emit(Instruction::LocalGet(ev));
            cg.emit_store_slot(16, elem_vt);
            cg.emit(Instruction::LocalGet(j));
            cg.emit(Instruction::I32Const(1));
            cg.emit(Instruction::I32Add);
            cg.emit(Instruction::LocalSet(j));
            cg.emit(Instruction::Br(0));
          }
          cg.emit(Instruction::End);
          cg.emit(Instruction::End);
          cg.block_depth -= 2;
        };

        for fixed_list in &args[1..args.len() - 1] {
          self.emit_expr(fixed_list)?;
          let l_tmp = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalSet(l_tmp));
          append_one_list(self, l_tmp, acc);
          self.emit(Instruction::LocalGet(l_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
        }

        self.emit_expr(&args[args.len() - 1])?;
        let tail_lists = self.alloc_local(ValType::I32);
        let tail_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(tail_lists));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(tail_len));
        let outer_i = self.alloc_local(ValType::I32);
        let sub_list = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(outer_i));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(outer_i));
          self.emit(Instruction::LocalGet(tail_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(tail_lists));
          self.emit(Instruction::LocalGet(outer_i));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::LocalSet(sub_list));
          append_one_list(self, sub_list, acc);
          self.emit(Instruction::LocalGet(outer_i));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(outer_i));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
        self.emit(Instruction::LocalGet(tail_lists));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(acc));
        Ok(())
      }
      Some("&+") if args.len() >= 2 => {
        // Sum fixed f64 arguments `args[1..args.len()-1]` plus all elements of tail `List<Number>` at `args[args.len()-1]`.
        // Seed `acc` from the first operand so `(&+ & ([] -0.0))` preserves `-0.0` (only empty sums return `+0.0`).
        let acc = self.alloc_local(ValType::F64);
        let has_val = self.alloc_local(ValType::I32);
        let v_tmp = self.alloc_local(ValType::F64);
        self.emit(Instruction::F64Const(Ieee64::from(0.0)));
        self.emit(Instruction::LocalSet(acc));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(has_val));
        for fixed in &args[1..args.len() - 1] {
          self.emit_expr(fixed)?;
          self.emit(Instruction::LocalSet(v_tmp));
          self.emit(Instruction::LocalGet(has_val));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::F64Add);
          self.emit(Instruction::LocalSet(acc));
          self.emit(Instruction::Else);
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::LocalSet(acc));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(has_val));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        self.emit_expr(&args[args.len() - 1])?;
        let tail_ptr = self.alloc_local(ValType::I32);
        let tail_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(tail_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(tail_len));
        let idx = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(idx));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(idx));
          self.emit(Instruction::LocalGet(tail_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(tail_ptr));
          self.emit(Instruction::LocalGet(idx));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::F64Load(mem_f64(16)));
          self.emit(Instruction::LocalSet(v_tmp));
          self.emit(Instruction::LocalGet(has_val));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::F64Add);
          self.emit(Instruction::LocalSet(acc));
          self.emit(Instruction::Else);
          self.emit(Instruction::LocalGet(v_tmp));
          self.emit(Instruction::LocalSet(acc));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::LocalSet(has_val));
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
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(acc));
        Ok(())
      }
      Some("[]" | "list") if args.len() >= 2 => {
        // Construct a list from fixed items `args[1..args.len()-1]` plus tail list `args[args.len()-1]`.
        let tail_expr = &args[args.len() - 1];
        if args.len() == 2 {
          return self.emit_expr(tail_expr);
        }
        let tail_eff = self.effective_type(tail_expr);
        if matches!(tail_eff.as_ref(), CalcitTypeAnnotation::Tuple(_)) {
          return Err(PerceusCodegenError::new(
            self.owner,
            "unsupported heterogeneous Tuple tail in `[]` spread with fixed prefix on Perceus RC WASM backend",
          ));
        }
        let out_elem = extract_list_elem_type(expr_ty)
          .or_else(|| extract_list_elem_type(self.effective_type(tail_expr).as_ref()))
          .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Any));
        let elem_vt = wasm_val_type(out_elem.as_ref());
        let elem_heap = classify_ownership(out_elem.as_ref()).is_heap_managed() && elem_vt == ValType::I32;
        let desc_id = if elem_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let zero = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(zero));
        let acc = self.emit_alloc_list_of_len(zero, desc_id);
        for fixed in &args[1..args.len() - 1] {
          let f_eff = self.effective_type(fixed);
          let ev = self.alloc_local(elem_vt);
          if matches!(out_elem.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic)
            && !matches!(f_eff.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic)
          {
            self.emit_any_box(fixed, "")?;
          } else {
            self.emit_expr(fixed)?;
          }
          self.emit(Instruction::LocalSet(ev));
          let old_len = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalSet(old_len));
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::I32Const(desc_id));
          self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
          self.emit(Instruction::LocalTee(acc));
          self.emit(Instruction::LocalGet(old_len));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(ev));
          self.emit_store_slot(16, elem_vt);
        }
        self.emit_expr(tail_expr)?;
        let tail_ptr = self.alloc_local(ValType::I32);
        let tail_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalTee(tail_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(tail_len));
        let j = self.alloc_local(ValType::I32);
        let ev = self.alloc_local(elem_vt);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(j));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::LocalGet(tail_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(tail_ptr));
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit_load_slot(16, elem_vt);
          self.emit(Instruction::LocalSet(ev));
          if elem_heap {
            self.emit(Instruction::LocalGet(ev));
            self.emit(Instruction::Call(FN_RC_DUP));
          }
          let old_len = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalSet(old_len));
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::I32Const(desc_id));
          self.emit(Instruction::Call(FN_LIST_PREPARE_APPEND));
          self.emit(Instruction::LocalTee(acc));
          self.emit(Instruction::LocalGet(old_len));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(ev));
          self.emit_store_slot(16, elem_vt);
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(j));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(acc));
        Ok(())
      }
      Some("&map:dissoc") if args.len() >= 3 => {
        // `(&apply-proc "|&map:dissoc" map fixed_keys... tail_key_list)`
        let map_expr = &args[1];
        let fixed_keys = &args[2..args.len() - 1];
        let tail_expr = &args[args.len() - 1];
        let map_eff = self.effective_type(map_expr);
        let (mut k_acc, v_acc) = extract_map_kv_types(map_eff.as_ref())
          .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
        for k_expr in fixed_keys {
          let k_eff = self.effective_type(k_expr);
          k_acc = merge_type_evidence(&k_acc, &k_eff);
        }
        if let Some(tail_elem) = extract_list_elem_type(self.effective_type(tail_expr).as_ref()) {
          k_acc = merge_type_evidence(&k_acc, &tail_elem);
        }
        let k_val_ty = wasm_val_type(k_acc.as_ref());
        let k_is_heap = classify_ownership(k_acc.as_ref()).is_heap_managed() && k_val_ty == ValType::I32;
        let v_is_heap = classify_ownership(v_acc.as_ref()).is_heap_managed();
        let desc_id = map_desc_id(k_is_heap, v_is_heap);

        self.emit_expr(map_expr)?;
        let map_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(map_tmp));

        let mut k_tmps = Vec::with_capacity(fixed_keys.len());
        for k_expr in fixed_keys {
          self.emit_expr(k_expr)?;
          let tmp = self.alloc_local(k_val_ty);
          self.emit(Instruction::LocalSet(tmp));
          k_tmps.push(tmp);
        }
        self.emit_expr(tail_expr)?;
        let tail_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(tail_ptr));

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
          self.emit(Instruction::LocalGet(map_tmp));
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Const(desc_id));
          self.emit(Instruction::Call(FN_MAP_REMOVE_AT));
          self.emit(Instruction::LocalSet(map_tmp));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }

        let tail_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(tail_len));
        if fixed_keys.is_empty() {
          // Preserve public `dissoc` contract: at least one key must be supplied.
          self.emit(Instruction::LocalGet(tail_len));
          self.emit(Instruction::I32Eqz);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(tail_ptr));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::LocalGet(map_tmp));
          self.emit(Instruction::Call(FN_RC_DROP));
          self.emit(Instruction::Unreachable);
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        let j = self.alloc_local(ValType::I32);
        let k_elem = self.alloc_local(k_val_ty);
        let idx_tmp = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(j));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::LocalGet(tail_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(tail_ptr));
          self.emit(Instruction::LocalGet(j));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit_load_slot(16, k_val_ty);
          self.emit(Instruction::LocalSet(k_elem));
          self.emit_map_find_index_with_depth(map_tmp, k_elem, k_acc.as_ref(), 0)?;
          self.emit(Instruction::LocalSet(idx_tmp));
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32GeS);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(map_tmp));
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Const(desc_id));
          self.emit(Instruction::Call(FN_MAP_REMOVE_AT));
          self.emit(Instruction::LocalSet(map_tmp));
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
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(map_tmp));
        Ok(())
      }
      Some("&merge") if args.len() >= 2 => {
        // `(&apply-proc "|&merge" fixed_maps... tail_map_list)` (supports both `args.len() >= 3` and tail-only `args.len() == 2`).
        let fixed_maps = &args[1..args.len() - 1];
        let tail_expr = &args[args.len() - 1];
        let (k_ty, v_ty) = extract_map_kv_types(expr_ty)
          .or_else(|| {
            fixed_maps
              .first()
              .and_then(|b| extract_map_kv_types(self.effective_type(b).as_ref()))
          })
          .or_else(|| extract_list_elem_type(self.effective_type(tail_expr).as_ref()).and_then(|et| extract_map_kv_types(et.as_ref())))
          .unwrap_or_else(|| (Arc::new(CalcitTypeAnnotation::Never), Arc::new(CalcitTypeAnnotation::Never)));
        let k_vt = wasm_val_type(k_ty.as_ref());
        let v_vt = wasm_val_type(v_ty.as_ref());
        let k_heap = classify_ownership(k_ty.as_ref()).is_heap_managed() && k_vt == ValType::I32;
        let v_heap = classify_ownership(v_ty.as_ref()).is_heap_managed() && v_vt == ValType::I32;

        let acc = self.alloc_local(ValType::I32);
        let mut fixed_ptrs = Vec::with_capacity(fixed_maps.len());
        if let Some((first_m, rest_m)) = fixed_maps.split_first() {
          self.emit_expr(first_m)?;
          self.emit(Instruction::LocalSet(acc));
          for m in rest_m {
            self.emit_expr(m)?;
            let mp = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalSet(mp));
            fixed_ptrs.push(mp);
          }
        } else {
          let m_desc = map_desc_id(k_heap, v_heap);
          self.emit(Instruction::I32Const(16));
          self.emit(Instruction::Call(FN_ALLOC));
          self.emit(Instruction::LocalTee(acc));
          self.emit(Instruction::I32Const((16 << 16) | (m_desc & 0xFFFF)));
          self.emit(Instruction::I32Store(mem_i32(4)));
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(acc));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32Store(mem_i32(12)));
        }
        self.emit_expr(tail_expr)?;
        let tail_ptr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalSet(tail_ptr));

        let merge_one_map = |cg: &mut Self, src_map: u32, acc_map: u32| -> Result<(), PerceusCodegenError> {
          let m_len = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::LocalGet(src_map));
          cg.emit(Instruction::I32Load(mem_i32(8)));
          cg.emit(Instruction::LocalSet(m_len));
          let idx = cg.alloc_local(ValType::I32);
          let kv_k = cg.alloc_local(k_vt);
          let kv_v = cg.alloc_local(v_vt);
          cg.emit(Instruction::I32Const(0));
          cg.emit(Instruction::LocalSet(idx));
          cg.emit(Instruction::Block(BlockType::Empty));
          cg.emit(Instruction::Loop(BlockType::Empty));
          cg.block_depth += 2;
          {
            cg.emit(Instruction::LocalGet(idx));
            cg.emit(Instruction::LocalGet(m_len));
            cg.emit(Instruction::I32GeU);
            cg.emit(Instruction::BrIf(1));
            cg.emit(Instruction::LocalGet(src_map));
            cg.emit(Instruction::LocalGet(idx));
            cg.emit(Instruction::I32Const(4));
            cg.emit(Instruction::I32Shl);
            cg.emit(Instruction::I32Add);
            cg.emit_load_slot(16, k_vt);
            cg.emit(Instruction::LocalSet(kv_k));
            cg.emit(Instruction::LocalGet(src_map));
            cg.emit(Instruction::LocalGet(idx));
            cg.emit(Instruction::I32Const(4));
            cg.emit(Instruction::I32Shl);
            cg.emit(Instruction::I32Add);
            cg.emit_load_slot(24, v_vt);
            cg.emit(Instruction::LocalSet(kv_v));
            if k_heap {
              cg.emit(Instruction::LocalGet(kv_k));
              cg.emit(Instruction::Call(FN_RC_DUP));
            }
            if v_heap {
              cg.emit(Instruction::LocalGet(kv_v));
              cg.emit(Instruction::Call(FN_RC_DUP));
            }
            let next_acc = cg.emit_map_put_kv(acc_map, kv_k, kv_v, k_ty.as_ref(), v_ty.as_ref(), true)?;
            cg.emit(Instruction::LocalGet(next_acc));
            cg.emit(Instruction::LocalSet(acc_map));
            cg.emit(Instruction::LocalGet(idx));
            cg.emit(Instruction::I32Const(1));
            cg.emit(Instruction::I32Add);
            cg.emit(Instruction::LocalSet(idx));
            cg.emit(Instruction::Br(0));
          }
          cg.emit(Instruction::End);
          cg.emit(Instruction::End);
          cg.block_depth -= 2;
          Ok(())
        };

        for mp in fixed_ptrs {
          merge_one_map(self, mp, acc)?;
          self.emit(Instruction::LocalGet(mp));
          self.emit(Instruction::Call(FN_RC_DROP));
        }

        let tail_len = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalSet(tail_len));
        let oi = self.alloc_local(ValType::I32);
        let sub_m = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::LocalSet(oi));
        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(oi));
          self.emit(Instruction::LocalGet(tail_len));
          self.emit(Instruction::I32GeU);
          self.emit(Instruction::BrIf(1));
          self.emit(Instruction::LocalGet(tail_ptr));
          self.emit(Instruction::LocalGet(oi));
          self.emit(Instruction::I32Const(3));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::LocalSet(sub_m));
          merge_one_map(self, sub_m, acc)?;
          self.emit(Instruction::LocalGet(oi));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalSet(oi));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;
        self.emit(Instruction::LocalGet(tail_ptr));
        self.emit(Instruction::Call(FN_RC_DROP));
        self.emit(Instruction::LocalGet(acc));
        Ok(())
      }
      Some("raise") if args.len() >= 2 => {
        let fixed = &args[1..args.len() - 1];
        let tail = &args[args.len() - 1];
        if self.wasi && self.boundary == crate::WasmBoundary::Component {
          return crate::perceus_component::emit_component_raise_spread_stderr(self, fixed, tail);
        }
        for arg in &args[1..] {
          self.emit_drop_expr_value(arg)?;
        }
        self.emit(Instruction::Unreachable);
        Ok(())
      }
      _ => Err(PerceusCodegenError::new(
        self.owner,
        format!("unsupported calcit.core direct call `calcit.core/{name}` in Perceus RC WASM prototype backend"),
      )),
    }
  }
}
