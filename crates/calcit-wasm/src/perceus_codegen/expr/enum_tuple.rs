//! Anonymous enum, nominal enum reflection, and tuple lowering for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn emit_anon_enum_construct(
    &mut self,
    variant: &EdnTag,
    payloads: &[PerceusExpr],
    reuse_ptr_local: Option<u32>,
  ) -> Result<(), PerceusCodegenError> {
    let tag_id = self.registry.tag_ids.get(variant.ref_str()).copied().unwrap_or(0);
    let mut evaluated = Vec::with_capacity(payloads.len());
    for p in payloads {
      let p_eff = self.effective_type(p);
      let v_ty = wasm_val_type(p_eff.as_ref());
      let is_heap = effective_ownership(p.ownership, p_eff.as_ref()).is_heap_managed() && v_ty == ValType::I32;
      let any_tag = self.registry.lookup_any_type_id(p_eff.as_ref(), "").unwrap_or(0);
      self.emit_expr(p)?;
      let tmp = self.alloc_set(v_ty);
      evaluated.push((tmp, v_ty, is_heap, any_tag));
    }

    let arity = evaluated.len() as i32;
    let total_bytes = (16 + arity * 16).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (DESC_ANON_ENUM & 0xFFFF);

    let ptr = self.alloc_local(ValType::I32);
    if let Some(reuse_local) = reuse_ptr_local {
      self.emit(Instruction::LocalGet(reuse_local));
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(reuse_local));
      self.emit(Instruction::Call(FN_RC_DROP_CHILDREN));
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(reuse_local));
      self.emit(Instruction::I32Const(total_bytes));
      self.emit(Instruction::Call(FN_ALLOC_REUSE));
    } else {
      self.emit(Instruction::I32Const(total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
    }
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::I32Const(kind_and_size));
    self.emit(Instruction::I32Store(mem_i32(4)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(tag_id));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(arity));
    self.emit(Instruction::I32Store(mem_i32(12)));

    for (j, (tmp, v_ty, is_heap, any_tag)) in evaluated.into_iter().enumerate() {
      let base = 16 + (j as u64) * 16;
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(any_tag));
      self.emit(Instruction::I32Store(mem_i32(base)));

      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(i32::from(is_heap)));
      self.emit(Instruction::I32Store(mem_i32(base + 4)));

      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(tmp));
      self.emit_store_slot(base + 8, v_ty);
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_anon_enum_match(
    &mut self,
    expr_eff: &CalcitTypeAnnotation,
    scrutinee: &PerceusExpr,
    enum_def: Option<&Arc<CalcitEnumDef>>,
    arms: &[calcit_core::perceus_rc::PerceusMatchArm],
  ) -> Result<(), PerceusCodegenError> {
    let scrut_eff = self.effective_type(scrutinee);
    self.emit_expr(scrutinee)?;
    let scrut_ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(scrut_ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    let tag_local = self.alloc_set(ValType::I32);

    let arity_local = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(scrut_ptr));
    self.emit(Instruction::I32Load(mem_i32(12)));
    self.emit(Instruction::LocalSet(arity_local));

    let res_ty = wasm_val_type(expr_eff);
    let mut open_ifs = 0usize;
    let mut saw_wildcard = false;

    for arm in arms {
      match &arm.pattern {
        PerceusMatchPattern::Variant {
          tag,
          variant_index,
          bindings,
        } => {
          let expected_tag_id = self.registry.tag_ids.get(tag.ref_str()).copied().unwrap_or(-1);
          self.emit(Instruction::LocalGet(tag_local));
          self.emit(Instruction::I32Const(expected_tag_id));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::LocalGet(arity_local));
          self.emit(Instruction::I32Const(bindings.len() as i32));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::I32And);
          self.emit(Instruction::If(BlockType::Result(res_ty)));
          self.block_depth += 1;
          open_ifs += 1;

          let mut bound_locals = Vec::with_capacity(bindings.len());
          for (j, binding) in bindings.iter().enumerate() {
            let b_eff = resolve_enum_variant_payload_type(enum_def, scrut_eff.as_ref(), tag, *variant_index, j)
              .map(|inst| merge_type_evidence(&binding.ty, &inst))
              .unwrap_or_else(|| binding.ty.clone());
            let p_ty = wasm_val_type(b_eff.as_ref());
            let b_is_heap = effective_ownership(binding.ownership, b_eff.as_ref()).is_heap_managed() && p_ty == ValType::I32;
            let local_key = binding.local();
            let b_wasm = self.bind_local_typed(local_key.clone(), p_ty, b_eff);
            let slot_base = 16 + (j as u64) * 16;
            self.emit(Instruction::LocalGet(scrut_ptr));
            self.emit_load_slot(slot_base + 8, p_ty);
            self.emit(Instruction::LocalSet(b_wasm));
            if b_is_heap {
              self.emit_dup_ptr(b_wasm);
            }
            bound_locals.push(local_key);
          }

          let arm_res = self.emit_expr(&arm.body);
          for local_key in &bound_locals {
            self.unbind_local(local_key);
          }
          arm_res?;
          self.emit(Instruction::Else);
        }
        PerceusMatchPattern::Wildcard => {
          self.emit_expr(&arm.body)?;
          saw_wildcard = true;
          break;
        }
      }
    }

    if !saw_wildcard {
      self.emit(Instruction::Unreachable);
    }
    for _ in 0..open_ifs {
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    if open_ifs > 0 && matches!(expr_eff, CalcitTypeAnnotation::Never) {
      self.emit(Instruction::Drop);
      self.emit(Instruction::Unreachable);
    }
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_enum_definition(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    enum_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let e_eff = self.effective_type(enum_expr);
    let def_id = if is_anonymous_enum_type_or_def(None, e_eff.as_ref()) {
      0
    } else {
      self
        .resolve_enum_layout(None, e_eff.as_ref(), None)
        .map(|l| l.enum_def_id)
        .unwrap_or(0)
    };
    let opt_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some`"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none`"))?;

    self.emit_expr(enum_expr)?;
    self.emit(Instruction::Call(FN_RC_DROP));

    let ptr = self.emit_alloc_header(opt_layout.total_bytes, opt_layout.kind_and_size);
    if def_id > 0 {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(def_id));
      self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));
    } else {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));
    }
    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_tuple_construct(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    if extract_list_elem_type(expr_ty).is_some() {
      return self.emit_list_literal(expr_ty, None, args);
    }
    let s_layout = self.resolve_struct_layout(None, expr_ty, None)?;
    if s_layout.fields.len() != args.len() {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!(
          "`&tuple` arity mismatch: layout has {} fields, got {}",
          s_layout.fields.len(),
          args.len()
        ),
      ));
    }
    let mut vals = Vec::with_capacity(args.len());
    for (i, a) in args.iter().enumerate() {
      self.emit_expr(a)?;
      let vt = s_layout.fields[i].val_type;
      let tmp = self.alloc_set(vt);
      vals.push((tmp, vt));
    }
    let ptr = self.emit_alloc_header(s_layout.total_bytes, s_layout.kind_and_size);
    if s_layout.base_key == "calcit.core/Tuple" {
      let n = s_layout.fields.len() as i32;
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(n));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(n));
      self.emit(Instruction::I32Store(mem_i32(12)));
    }
    for (i, (tmp, vt)) in vals.into_iter().enumerate() {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(tmp));
      self.emit_store_slot(s_layout.field_offset(i), vt);
    }
    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_tuple_nth(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    tuple_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let tuple_eff = self.effective_type(tuple_expr);
    if let Some(elem_ty) = extract_list_elem_type(tuple_eff.as_ref()) {
      let merged = merge_type_evidence(&Arc::new(expr_ty.clone()), &elem_ty);
      let vt = wasm_val_type(merged.as_ref());
      let is_heap = classify_ownership(merged.as_ref()).is_heap_managed() && vt == ValType::I32;

      self.emit_expr(tuple_expr)?;
      let xs_tmp = self.alloc_set(ValType::I32);
      self.emit_expr(idx_expr)?;
      let idx_f64 = self.alloc_set(ValType::F64);

      let len_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(len_tmp));
      let idx_tmp = self.emit_checked_list_index(idx_f64, len_tmp);

      let out = self.alloc_local(vt);
      self.emit(Instruction::LocalGet(xs_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(3));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit_load_slot(16, vt);
      self.emit(Instruction::LocalSet(out));
      if is_heap {
        self.emit_dup_ptr(out);
      }
      self.emit_drop_ptr(xs_tmp);
      self.emit(Instruction::LocalGet(out));
      return Ok(());
    }

    let s_layout = self.resolve_struct_layout(None, tuple_eff.as_ref(), None)?;
    let out_vt = wasm_val_type(expr_ty);
    self.emit_expr(tuple_expr)?;
    let s_tmp = self.alloc_set(ValType::I32);
    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_set(ValType::F64);

    let len_const = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(s_layout.fields.len() as i32));
    self.emit(Instruction::LocalSet(len_const));
    let idx_tmp = self.emit_checked_list_index(idx_f64, len_const);

    let out = self.alloc_local(out_vt);
    let mut opened = 0usize;
    for (fi, f) in s_layout.fields.iter().enumerate() {
      if f.val_type != out_vt {
        continue;
      }
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(fi as i32));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(s_tmp));
        self.emit_load_slot(s_layout.field_offset(fi), out_vt);
        self.emit(Instruction::LocalSet(out));
        if f.ownership.is_heap_managed() && out_vt == ValType::I32 {
          self.emit_dup_ptr(out);
        }
      }
      self.emit(Instruction::Else);
      opened += 1;
    }
    self.emit(Instruction::Unreachable);
    for _ in 0..opened {
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit_drop_ptr(s_tmp);
    self.emit(Instruction::LocalGet(out));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_anon_enum_dynamic_tag(
    &mut self,
    tag_expr: &PerceusExpr,
    payloads: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    let tag_eff = self.effective_type(tag_expr);
    let head_is_bool = matches!(tag_eff.as_ref(), CalcitTypeAnnotation::Bool);
    self.emit_expr(tag_expr)?;
    if head_is_bool {
      // Distinguish Bool heads (`0x8000_0000 | bool_val`) from interned Tag IDs (`0..`).
      self.emit(Instruction::I32Const(i32::MIN));
      self.emit(Instruction::I32Or);
    }
    let tag_tmp = self.alloc_set(ValType::I32);

    let mut evaluated = Vec::with_capacity(payloads.len());
    for p in payloads {
      let p_eff = self.effective_type(p);
      let v_ty = wasm_val_type(p_eff.as_ref());
      let is_heap = effective_ownership(p.ownership, p_eff.as_ref()).is_heap_managed() && v_ty == ValType::I32;
      let any_tag = self.registry.lookup_any_type_id(p_eff.as_ref(), "").unwrap_or(0);
      self.emit_expr(p)?;
      let tmp = self.alloc_set(v_ty);
      evaluated.push((tmp, v_ty, is_heap, any_tag));
    }

    let arity = evaluated.len() as i32;
    let total_bytes = (16 + arity * 16).max(MIN_ALLOC_BYTES);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (DESC_ANON_ENUM & 0xFFFF);

    let ptr = self.emit_alloc_header(total_bytes, kind_and_size);
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(tag_tmp));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(arity));
    self.emit(Instruction::I32Store(mem_i32(12)));

    for (j, (tmp, v_ty, is_heap, any_tag)) in evaluated.into_iter().enumerate() {
      let base = 16 + (j as u64) * 16;
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(any_tag));
      self.emit(Instruction::I32Store(mem_i32(base)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(i32::from(is_heap)));
      self.emit(Instruction::I32Store(mem_i32(base + 4)));
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::LocalGet(tmp));
      self.emit_store_slot(base + 8, v_ty);
    }

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_runtime_enum_slot_count(&mut self, ptr: u32, count_i: u32) {
    // Dispatch on descriptor id so `AnyEnum` accepts both `DESC_ANON_ENUM` and nominal enum values.
    let desc_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Load(mem_i32(4)));
    self.emit(Instruction::I32Const(0xFFFF));
    self.emit(Instruction::I32And);
    self.emit(Instruction::LocalSet(desc_tmp));

    self.emit(Instruction::LocalGet(desc_tmp));
    self.emit(Instruction::I32Const(DESC_ANON_ENUM));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Load(mem_i32(12)));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(count_i));
    }
    self.emit(Instruction::Else);
    {
      let v_idx = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(v_idx));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(count_i));
      let enum_specs: Vec<(i32, Vec<usize>)> = self
        .registry
        .enums
        .iter()
        .map(|e| (e.desc_id, e.variants.iter().map(|v| v.payloads.len()).collect()))
        .collect();
      for (desc_id, variant_arities) in enum_specs {
        self.emit(Instruction::LocalGet(desc_tmp));
        self.emit(Instruction::I32Const(desc_id));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        for (vi, arity) in variant_arities.into_iter().enumerate() {
          self.emit(Instruction::LocalGet(v_idx));
          self.emit(Instruction::I32Const(vi as i32));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::I32Const((1 + arity) as i32));
          self.emit(Instruction::LocalSet(count_i));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
  }

  pub(in crate::perceus_codegen) fn emit_enum_count_proc(&mut self, enum_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let e_eff = self.effective_type(enum_expr);
    self.emit_expr(enum_expr)?;
    let ptr = self.alloc_set(ValType::I32);

    let count_i = self.alloc_local(ValType::I32);
    if is_anonymous_enum_type_or_def(None, e_eff.as_ref()) {
      self.emit_runtime_enum_slot_count(ptr, count_i);
    } else {
      let e_layout = self.resolve_enum_layout(None, e_eff.as_ref(), None)?;
      let v_idx = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(v_idx));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(count_i));
      for (vi, v) in e_layout.variants.iter().enumerate() {
        self.emit(Instruction::LocalGet(v_idx));
        self.emit(Instruction::I32Const(vi as i32));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::I32Const((1 + v.payloads.len()) as i32));
        self.emit(Instruction::LocalSet(count_i));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
    }

    self.emit_drop_ptr(ptr);
    self.emit(Instruction::LocalGet(count_i));
    self.emit(Instruction::F64ConvertI32U);
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_enum_nth_proc(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    enum_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let e_eff = self.effective_type(enum_expr);
    let out_vt = wasm_val_type(expr_ty);
    let out_is_any = matches!(expr_ty, CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic);

    self.emit_expr(enum_expr)?;
    let ptr = self.alloc_set(ValType::I32);
    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_set(ValType::F64);

    if is_anonymous_enum_type_or_def(None, e_eff.as_ref()) {
      let total_slots = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Load(mem_i32(12)));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(total_slots));
      let idx_tmp = self.emit_checked_list_index(idx_f64, total_slots);

      let out = self.alloc_local(out_vt);
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        if out_vt == ValType::F64 {
          self.emit(Instruction::Unreachable);
        } else if out_is_any {
          let tag_any_id = self.registry.lookup_any_type_id(&CalcitTypeAnnotation::Tag, "").unwrap_or(0);
          let bool_any_id = self.registry.lookup_any_type_id(&CalcitTypeAnnotation::Bool, "").unwrap_or(0);
          let tag_v = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalSet(tag_v));
          let bx = self.emit_alloc_header(BOXED_EXISTENTIAL_BYTES, ANY_KIND_AND_SIZE);
          // If bit 31 is set (`tag_v < 0`), head is a Bool (`tag_v & 1`); otherwise an interned Tag ID.
          self.emit(Instruction::LocalGet(tag_v));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32LtS);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::I32Const(bool_any_id));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32Store(mem_i32(12)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalGet(tag_v));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32And);
          self.emit(Instruction::I32Store(mem_i32(16)));
          self.emit(Instruction::Else);
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::I32Const(tag_any_id));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::I32Store(mem_i32(12)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalGet(tag_v));
          self.emit(Instruction::I32Store(mem_i32(16)));
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalSet(out));
        } else {
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::I32Load(mem_i32(8)));
          if matches!(expr_ty, CalcitTypeAnnotation::Bool) {
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32And);
          }
          self.emit(Instruction::LocalSet(out));
        }
      }
      self.emit(Instruction::Else);
      {
        let slot_addr = self.alloc_local(ValType::I32);
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::LocalGet(idx_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalSet(slot_addr));

        if out_vt == ValType::F64 {
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(20)));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::Unreachable);
          self.emit(Instruction::End);
          self.block_depth -= 1;

          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::F64Load(mem_f64(24)));
          self.emit(Instruction::LocalSet(out));
        } else if out_is_any {
          let is_h = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(20)));
          self.emit(Instruction::LocalTee(is_h));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(24)));
          self.emit(Instruction::Call(FN_RC_DUP));
          self.emit(Instruction::End);
          self.block_depth -= 1;

          let bx = self.emit_alloc_header(BOXED_EXISTENTIAL_BYTES, ANY_KIND_AND_SIZE);
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(16)));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalGet(is_h));
          self.emit(Instruction::I32Store(mem_i32(12)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I64Load(mem_f64(24)));
          self.emit(Instruction::I64Store(mem_f64(16)));
          self.emit(Instruction::LocalGet(bx));
          self.emit(Instruction::LocalSet(out));
        } else {
          let v_i32 = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(24)));
          self.emit(Instruction::LocalSet(v_i32));
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(20)));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit_dup_ptr(v_i32);
          self.emit(Instruction::End);
          self.block_depth -= 1;
          self.emit(Instruction::LocalGet(v_i32));
          self.emit(Instruction::LocalSet(out));
        }
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit_drop_ptr(ptr);
      self.emit(Instruction::LocalGet(out));
      return Ok(());
    }

    let e_layout = self.resolve_enum_layout(None, e_eff.as_ref(), None)?;
    let v_idx = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(v_idx));

    let out = self.alloc_local(out_vt);
    let mut v_opened = 0usize;
    for (vi, v) in e_layout.variants.iter().enumerate() {
      self.emit(Instruction::LocalGet(v_idx));
      self.emit(Instruction::I32Const(vi as i32));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        let total = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const((1 + v.payloads.len()) as i32));
        self.emit(Instruction::LocalSet(total));
        let idx_tmp = self.emit_checked_list_index(idx_f64, total);

        let mut s_opened = 0usize;
        if out_vt == ValType::I32 && !out_is_any {
          let tid = self.registry.tag_ids.get(v.tag.ref_str()).copied().unwrap_or(0);
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Eqz);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::I32Const(tid));
          self.emit(Instruction::LocalSet(out));
          self.emit(Instruction::Else);
          s_opened += 1;
        }
        for (pi, &(p_vt, p_own)) in v.payloads.iter().enumerate() {
          if p_vt != out_vt {
            continue;
          }
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Const((pi + 1) as i32));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          {
            self.emit(Instruction::LocalGet(ptr));
            self.emit_load_slot(EnumLayout::payload_offset(pi), out_vt);
            self.emit(Instruction::LocalSet(out));
            if p_own.is_heap_managed() && out_vt == ValType::I32 {
              self.emit_dup_ptr(out);
            }
          }
          self.emit(Instruction::Else);
          s_opened += 1;
        }
        self.emit(Instruction::Unreachable);
        for _ in 0..s_opened {
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
      }
      self.emit(Instruction::Else);
      v_opened += 1;
    }
    self.emit(Instruction::Unreachable);
    for _ in 0..v_opened {
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit_drop_ptr(ptr);
    self.emit(Instruction::LocalGet(out));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_enum_assoc_proc(
    &mut self,
    enum_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
    val_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let e_eff = self.effective_type(enum_expr);
    let val_eff = self.effective_type(val_expr);
    let val_vt = wasm_val_type(val_eff.as_ref());
    let val_is_heap = effective_ownership(val_expr.ownership, val_eff.as_ref()).is_heap_managed() && val_vt == ValType::I32;
    let val_any_tag = self.registry.lookup_any_type_id(val_eff.as_ref(), "").unwrap_or(0);

    self.emit_expr(enum_expr)?;
    let src = self.alloc_set(ValType::I32);
    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_set(ValType::F64);
    self.emit_expr(val_expr)?;
    let val_tmp = self.alloc_set(val_vt);

    if !is_anonymous_enum_type_or_def(None, e_eff.as_ref()) {
      let e_layout = self.resolve_enum_layout(None, e_eff.as_ref(), None)?;
      let v_idx = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(v_idx));

      let dst = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(e_layout.total_bytes));
      self.emit(Instruction::Call(FN_ALLOC));
      self.emit(Instruction::LocalTee(dst));
      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::I32Load(mem_i32(4)));
      self.emit(Instruction::I32Store(mem_i32(4)));
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(v_idx));
      self.emit(Instruction::I32Store(mem_i32(8)));

      let mut v_opened = 0usize;
      for (vi, v) in e_layout.variants.iter().enumerate() {
        self.emit(Instruction::LocalGet(v_idx));
        self.emit(Instruction::I32Const(vi as i32));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          let total = self.alloc_local(ValType::I32);
          self.emit(Instruction::I32Const((1 + v.payloads.len()) as i32));
          self.emit(Instruction::LocalSet(total));
          let idx_tmp = self.emit_checked_list_index(idx_f64, total);

          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Eqz);
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit(Instruction::Unreachable);
          self.emit(Instruction::End);
          self.block_depth -= 1;

          for (pi, &(p_vt, p_own)) in v.payloads.iter().enumerate() {
            let offset = EnumLayout::payload_offset(pi);
            self.emit(Instruction::LocalGet(idx_tmp));
            self.emit(Instruction::I32Const((pi + 1) as i32));
            self.emit(Instruction::I32Eq);
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            {
              if p_vt == val_vt {
                self.emit(Instruction::LocalGet(dst));
                self.emit(Instruction::LocalGet(val_tmp));
                self.emit_store_slot(offset, p_vt);
              } else {
                self.emit(Instruction::Unreachable);
              }
            }
            self.emit(Instruction::Else);
            {
              let copied = self.alloc_local(p_vt);
              self.emit(Instruction::LocalGet(src));
              self.emit_load_slot(offset, p_vt);
              self.emit(Instruction::LocalSet(copied));
              if p_own.is_heap_managed() && p_vt == ValType::I32 {
                self.emit_dup_ptr(copied);
              }
              self.emit(Instruction::LocalGet(dst));
              self.emit(Instruction::LocalGet(copied));
              self.emit_store_slot(offset, p_vt);
            }
            self.emit(Instruction::End);
            self.block_depth -= 1;
          }
        }
        self.emit(Instruction::Else);
        v_opened += 1;
      }
      self.emit(Instruction::Unreachable);
      for _ in 0..v_opened {
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }

      self.emit_drop_ptr(src);
      self.emit(Instruction::LocalGet(dst));
      return Ok(());
    }

    let arity = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(src));
    self.emit(Instruction::I32Load(mem_i32(12)));
    self.emit(Instruction::LocalSet(arity));

    let total_slots = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(arity));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalSet(total_slots));
    let idx_tmp = self.emit_checked_list_index(idx_f64, total_slots);

    // Slot 0 is the enum tag; `&enum:assoc` updates payload slots `1..=arity` (or tag if `idx == 0` and Tag).
    if !matches!(val_eff.as_ref(), CalcitTypeAnnotation::Tag) {
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    let total_bytes = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(arity));
    self.emit(Instruction::I32Const(4));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalSet(total_bytes));

    let dst = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(total_bytes));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(dst));
    self.emit(Instruction::LocalGet(src));
    self.emit(Instruction::I32Load(mem_i32(4)));
    self.emit(Instruction::I32Store(mem_i32(4)));
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(src));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(arity));
    self.emit(Instruction::I32Store(mem_i32(12)));

    let j_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(j_tmp));
    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(j_tmp));
      self.emit(Instruction::LocalGet(arity));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let off = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(j_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::LocalSet(off));

      let s_addr = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::LocalGet(off));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(s_addr));

      let d_addr = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(off));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(d_addr));

      self.emit(Instruction::LocalGet(j_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(d_addr));
        self.emit(Instruction::I32Const(val_any_tag));
        self.emit(Instruction::I32Store(mem_i32(16)));
        self.emit(Instruction::LocalGet(d_addr));
        self.emit(Instruction::I32Const(i32::from(val_is_heap)));
        self.emit(Instruction::I32Store(mem_i32(20)));
        self.emit(Instruction::LocalGet(d_addr));
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit_store_slot(24, val_vt);
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::LocalGet(s_addr));
        self.emit(Instruction::I32Load(mem_i32(20)));
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(s_addr));
        self.emit(Instruction::I32Load(mem_i32(24)));
        self.emit(Instruction::Call(FN_RC_DUP));
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(d_addr));
        self.emit(Instruction::LocalGet(s_addr));
        self.emit(Instruction::I32Load(mem_i32(16)));
        self.emit(Instruction::I32Store(mem_i32(16)));
        self.emit(Instruction::LocalGet(d_addr));
        self.emit(Instruction::LocalGet(s_addr));
        self.emit(Instruction::I32Load(mem_i32(20)));
        self.emit(Instruction::I32Store(mem_i32(20)));
        self.emit(Instruction::LocalGet(d_addr));
        self.emit(Instruction::LocalGet(s_addr));
        self.emit(Instruction::I64Load(mem_f64(24)));
        self.emit(Instruction::I64Store(mem_f64(24)));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit(Instruction::LocalGet(j_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(j_tmp));
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    if matches!(val_eff.as_ref(), CalcitTypeAnnotation::Tag) && val_vt == ValType::I32 {
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit_drop_ptr(src);
    self.emit(Instruction::LocalGet(dst));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_enum_contains(
    &mut self,
    receiver: &PerceusExpr,
    key_expr: &PerceusExpr,
    require_integer: bool,
  ) -> Result<(), PerceusCodegenError> {
    let recv_eff = self.effective_type(receiver);
    let key_eff = self.effective_type(key_expr);
    let key_vt = wasm_val_type(key_eff.as_ref());
    let key_is_heap = effective_ownership(key_expr.ownership, key_eff.as_ref()).is_heap_managed() && key_vt == ValType::I32;

    // Evaluate receiver then key in source order so side effects happen before type trap!
    self.emit_expr(receiver)?;
    let r_tmp = self.alloc_set(ValType::I32);
    self.emit_expr(key_expr)?;
    let k_tmp = self.alloc_set(key_vt);

    if !matches!(key_eff.as_ref(), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) {
      self.emit_drop_ptr(r_tmp);
      if key_is_heap {
        self.emit_drop_ptr(k_tmp);
      }
      self.emit(Instruction::Unreachable);
      return Ok(());
    }

    let count_i = self.alloc_local(ValType::I32);
    if is_anonymous_enum_type_or_def(None, recv_eff.as_ref()) {
      self.emit_runtime_enum_slot_count(r_tmp, count_i);
    } else {
      let e_layout = self.resolve_enum_layout(None, recv_eff.as_ref(), None)?;
      let v_idx = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(r_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(v_idx));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(count_i));
      for (vi, v) in e_layout.variants.iter().enumerate() {
        self.emit(Instruction::LocalGet(v_idx));
        self.emit(Instruction::I32Const(vi as i32));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::I32Const((1 + v.payloads.len()) as i32));
        self.emit(Instruction::LocalSet(count_i));
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
    }

    self.emit_drop_ptr(r_tmp);

    self.emit(Instruction::LocalGet(k_tmp));
    self.emit(Instruction::F64Const(Ieee64::from(0.0)));
    self.emit(Instruction::F64Ge);

    self.emit(Instruction::LocalGet(k_tmp));
    self.emit(Instruction::LocalGet(count_i));
    self.emit(Instruction::F64ConvertI32U);
    self.emit(Instruction::F64Lt);
    self.emit(Instruction::I32And);

    if require_integer {
      self.emit(Instruction::LocalGet(k_tmp));
      self.emit(Instruction::LocalGet(k_tmp));
      self.emit(Instruction::F64Trunc);
      self.emit(Instruction::F64Eq);
      self.emit(Instruction::I32And);
    }
    Ok(())
  }
}
