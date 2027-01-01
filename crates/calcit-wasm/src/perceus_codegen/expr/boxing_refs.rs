//! Any/dyn boxing, type predicates, refs, and Option/Result combinator lowering for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn emit_any_type_predicate(
    &mut self,
    arg: &PerceusExpr,
    expected_ty: &CalcitTypeAnnotation,
  ) -> Result<(), PerceusCodegenError> {
    let eff = self.effective_type(arg);
    let ptr = self.alloc_local(ValType::I32);
    let res = self.alloc_local(ValType::I32);
    self.emit_expr(arg)?;
    self.emit(Instruction::LocalSet(ptr));
    if let Some(expected_id) = self.registry.lookup_any_type_id(expected_ty, "") {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Load(mem_i32(4)));
      self.emit(Instruction::I32Const(0xFFFF));
      self.emit(Instruction::I32And);
      self.emit(Instruction::I32Const(DESC_ANY));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32Const(expected_id));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::I32And);
      self.emit(Instruction::Else);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::End);
      self.block_depth -= 1;
      self.emit(Instruction::LocalSet(res));
    } else {
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(res));
    }
    if !arg.borrowed && effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() {
      self.emit_drop_ptr(ptr);
    }
    self.emit(Instruction::LocalGet(res));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_union_descriptor_predicate(
    &mut self,
    arg: &PerceusExpr,
    expected_desc: i32,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_union_descriptor_range_predicate(arg, expected_desc, expected_desc)
  }

  pub(in crate::perceus_codegen) fn emit_union_descriptor_range_predicate(
    &mut self,
    arg: &PerceusExpr,
    min_desc: i32,
    max_desc: i32,
  ) -> Result<(), PerceusCodegenError> {
    let eff = self.effective_type(arg);
    let is_heap = effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32;
    self.emit_expr(arg)?;
    let ptr = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(ptr));
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    let desc = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Load(mem_i32(4)));
    self.emit(Instruction::I32Const(0xFFFF));
    self.emit(Instruction::I32And);
    if min_desc == max_desc {
      self.emit(Instruction::I32Const(min_desc));
      self.emit(Instruction::I32Eq);
    } else {
      self.emit(Instruction::LocalTee(desc));
      self.emit(Instruction::I32Const(min_desc));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::LocalGet(desc));
      self.emit(Instruction::I32Const(max_desc));
      self.emit(Instruction::I32LeS);
      self.emit(Instruction::I32And);
    }
    self.emit(Instruction::Else);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::End);
    self.block_depth -= 1;
    if is_heap && !arg.borrowed {
      let res = self.alloc_set(ValType::I32);
      self.emit_drop_ptr(ptr);
      self.emit(Instruction::LocalGet(res));
    }
    Ok(())
  }

  pub(crate) fn emit_scalar_union_box(
    &mut self,
    value: &PerceusExpr,
    actual_ty: &CalcitTypeAnnotation,
  ) -> Result<(), PerceusCodegenError> {
    let canonical_ty = match actual_ty {
      CalcitTypeAnnotation::Numeric(_) => &CalcitTypeAnnotation::Number,
      other => other,
    };
    let type_tag_id = self
      .registry
      .lookup_any_type_id(canonical_ty, "")
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("cannot assign union scalar box tag for `{actual_ty:?}`")))?;
    let val_ty = wasm_val_type(actual_ty);
    self.emit_expr(value)?;
    let val_tmp = self.alloc_set(val_ty);

    let ptr = self.emit_alloc_header(BOXED_EXISTENTIAL_BYTES, ANY_KIND_AND_SIZE);
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(type_tag_id));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Store(mem_i32(12)));
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(val_tmp));
    self.emit_store_slot(16, val_ty);
    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_static_type_predicate(
    &mut self,
    arg: &PerceusExpr,
    matches_kind: bool,
  ) -> Result<(), PerceusCodegenError> {
    let eff = self.effective_type(arg);
    self.emit_expr(arg)?;
    if effective_ownership(arg.ownership, eff.as_ref()).is_heap_managed() && wasm_val_type(eff.as_ref()) == ValType::I32 {
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      self.emit(Instruction::Drop);
    }
    self.emit(Instruction::I32Const(i32::from(matches_kind)));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_any_box(
    &mut self,
    value: &PerceusExpr,
    precomputed_key: &str,
  ) -> Result<(), PerceusCodegenError> {
    let val_eff = self.effective_type(value);
    let val_eff = unwrap_schema_alias(val_eff.as_ref()).unwrap_or(val_eff);
    reject_colliding_scalar_union_box(self.owner, val_eff.as_ref(), precomputed_key)?;
    let type_tag_id = self
      .registry
      .lookup_any_type_id(val_eff.as_ref(), precomputed_key)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("cannot assign deterministic `Any` type tag for `{val_eff:?}`")))?;
    let val_ty = wasm_val_type(val_eff.as_ref());
    let is_heap = classify_ownership(val_eff.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    self.emit_expr(value)?;
    let val_tmp = self.alloc_set(val_ty);

    let ptr = self.emit_alloc_header(BOXED_EXISTENTIAL_BYTES, ANY_KIND_AND_SIZE);

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(type_tag_id));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(i32::from(is_heap)));
    self.emit(Instruction::I32Store(mem_i32(12)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(val_tmp));
    self.emit_store_slot(16, val_ty);

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_any_downcast(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    boxed: &PerceusExpr,
    target_ty: &CalcitTypeAnnotation,
    precomputed_key: &str,
  ) -> Result<(), PerceusCodegenError> {
    let norm_target = unwrap_schema_alias(target_ty).unwrap_or_else(|| Arc::new(target_ty.clone()));
    let expected_tag_id = self
      .registry
      .lookup_any_type_id(norm_target.as_ref(), precomputed_key)
      .ok_or_else(|| {
        PerceusCodegenError::new(
          self.owner,
          format!("cannot assign deterministic `Any` downcast type tag for `{norm_target:?}`"),
        )
      })?;
    let target_val_ty = wasm_val_type(norm_target.as_ref());
    let target_is_heap = classify_ownership(norm_target.as_ref()).is_heap_managed() && target_val_ty == ValType::I32;

    let fallback_opt = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![norm_target]));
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

    self.emit_expr(boxed)?;
    let box_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(box_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Const(expected_tag_id));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let payload_tmp = self.alloc_local(target_val_ty);
      self.emit(Instruction::LocalGet(box_tmp));
      self.emit_load_slot(16, target_val_ty);
      self.emit(Instruction::LocalSet(payload_tmp));
      if target_is_heap {
        self.emit_dup_ptr(payload_tmp);
      }
      self.emit_drop_ptr(box_tmp);

      let opt_ptr = self.emit_alloc_header(opt_layout.total_bytes, opt_layout.kind_and_size);

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::LocalGet(payload_tmp));
      self.emit_store_slot(EnumLayout::payload_offset(0), target_val_ty);

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit_drop_ptr(box_tmp);

      let opt_ptr = self.emit_alloc_header(opt_layout.total_bytes, opt_layout.kind_and_size);

      self.emit(Instruction::LocalGet(opt_ptr));
      self.emit(Instruction::I32Const(none_idx as i32));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(opt_ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_dyn_box(
    &mut self,
    value: &PerceusExpr,
    trait_def: &Arc<CalcitTrait>,
  ) -> Result<(), PerceusCodegenError> {
    let val_eff = self.effective_type(value);
    if let CalcitTypeAnnotation::DynTrait(inner_trait) = val_eff.as_ref()
      && self.registry.trait_canonical_key(inner_trait) == self.registry.trait_canonical_key(trait_def)
    {
      return self.emit_expr(value);
    }
    let vtable_id = self.registry.lookup_dyn_vtable_id(trait_def, val_eff.as_ref()).ok_or_else(|| {
      PerceusCodegenError::new(
        self.owner,
        format!(
          "cannot resolve `dyn {}` vtable for concrete type `{val_eff:?}`",
          self.registry.trait_canonical_key(trait_def)
        ),
      )
    })?;
    let val_ty = wasm_val_type(val_eff.as_ref());
    let inner_is_heap = classify_ownership(val_eff.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    self.emit_expr(value)?;
    let val_tmp = self.alloc_set(val_ty);

    let ptr = self.emit_alloc_header(BOXED_EXISTENTIAL_BYTES, DYN_TRAIT_KIND_AND_SIZE);

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(vtable_id as i32));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(i32::from(inner_is_heap)));
    self.emit(Instruction::I32Store(mem_i32(12)));

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(val_tmp));
    self.emit_store_slot(16, val_ty);

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_ref_new(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    self.expect_arity("ref", args, 1)?;
    let arg_eff = self.effective_type(&args[0]);
    let payload_ty = extract_ref_payload_type(expr_ty)
      .map(|rt| merge_type_evidence(&rt, &arg_eff))
      .unwrap_or(arg_eff);
    let val_ty = wasm_val_type(payload_ty.as_ref());
    let is_heap = classify_ownership(payload_ty.as_ref()).is_heap_managed() && val_ty == ValType::I32;
    let desc_id = if is_heap { DESC_REF_HEAP } else { DESC_REF_SCALAR };
    let kind_and_size = (MIN_ALLOC_BYTES << 16) | (desc_id & 0xFFFF);

    self.emit_expr(&args[0])?;
    let val_tmp = self.alloc_set(val_ty);

    let ptr = self.emit_alloc_header(MIN_ALLOC_BYTES, kind_and_size);

    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(val_tmp));
    self.emit_store_slot(8, val_ty);

    self.emit(Instruction::LocalGet(ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_ref_deref(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    target: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let target_eff = self.effective_type(target);
    let payload_ty = extract_ref_payload_type(target_eff.as_ref())
      .map(|rt| merge_type_evidence(&Arc::new(expr_ty.clone()), &rt))
      .unwrap_or_else(|| Arc::new(expr_ty.clone()));
    let val_ty = wasm_val_type(payload_ty.as_ref());
    let is_heap = classify_ownership(payload_ty.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    self.emit_expr(target)?;
    let ref_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(ref_tmp));
    self.emit_load_slot(8, val_ty);
    let val_tmp = self.alloc_set(val_ty);

    if is_heap {
      self.emit_dup_ptr(val_tmp);
    }
    self.emit_drop_ptr(ref_tmp);
    self.emit(Instruction::LocalGet(val_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_reset_ref_parts(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    target: &PerceusExpr,
    value: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let target_eff = self.effective_type(target);
    let val_eff = self.effective_type(value);
    let mut payload_ty = merge_type_evidence(&Arc::new(expr_ty.clone()), &val_eff);
    if let Some(rt) = extract_ref_payload_type(target_eff.as_ref()) {
      payload_ty = merge_type_evidence(&payload_ty, &rt);
    }
    let val_ty = wasm_val_type(payload_ty.as_ref());
    let is_heap = classify_ownership(payload_ty.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    self.emit_expr(target)?;
    let ref_tmp = self.alloc_set(ValType::I32);

    self.emit_expr(value)?;
    let val_tmp = self.alloc_set(val_ty);

    if is_heap {
      let old_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(ref_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(old_tmp));

      self.emit(Instruction::LocalGet(ref_tmp));
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit_dup_ptr(val_tmp);
      self.emit_drop_ptr(old_tmp);
    } else {
      self.emit(Instruction::LocalGet(ref_tmp));
      self.emit(Instruction::LocalGet(val_tmp));
      self.emit_store_slot(8, val_ty);
    }

    self.emit_drop_ptr(ref_tmp);
    self.emit(Instruction::LocalGet(val_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_ref_swap(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    if args.len() < 2 {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!("`swap!` expects at least 2 arguments, got {}", args.len()),
      ));
    }
    let target_eff = self.effective_type(&args[0]);
    let fn_eff = self.effective_type(&args[1]);
    let fn_sig = fn_eff.resolve_to_fn();
    let mut payload_ty = Arc::new(expr_ty.clone());
    if let Some(rt) = extract_ref_payload_type(target_eff.as_ref()) {
      payload_ty = merge_type_evidence(&payload_ty, &rt);
    }
    if let Some(sig) = &fn_sig {
      payload_ty = merge_type_evidence(&payload_ty, &sig.return_type);
      if let Some(p0) = sig.arg_types.first() {
        payload_ty = merge_type_evidence(&payload_ty, p0);
      }
    }
    let val_ty = wasm_val_type(payload_ty.as_ref());
    let is_heap = classify_ownership(payload_ty.as_ref()).is_heap_managed() && val_ty == ValType::I32;

    self.emit_expr(&args[0])?;
    let ref_tmp = self.alloc_set(ValType::I32);

    self.emit_expr(&args[1])?;
    let fn_tmp = self.alloc_set(ValType::I32);

    let mut extra_tmps: Vec<(u32, ValType)> = Vec::with_capacity(args.len() - 2);
    for (i, extra) in args[2..].iter().enumerate() {
      let extra_eff = self.effective_type(extra);
      let merged = if let Some(sig) = &fn_sig
        && let Some(pt) = sig.arg_types.get(1 + i)
      {
        merge_type_evidence(pt, &extra_eff)
      } else {
        extra_eff
      };
      let v_ty = wasm_val_type(merged.as_ref());
      self.emit_expr(extra)?;
      let tmp = self.alloc_set(v_ty);
      extra_tmps.push((tmp, v_ty));
    }

    let cur_tmp = self.alloc_local(val_ty);
    self.emit(Instruction::LocalGet(ref_tmp));
    self.emit_load_slot(8, val_ty);
    self.emit(Instruction::LocalSet(cur_tmp));
    if is_heap {
      self.emit_dup_ptr(cur_tmp);
    }

    let mut sig_params = Vec::with_capacity(2 + extra_tmps.len());
    sig_params.push(ValType::I32);
    sig_params.push(val_ty);
    for &(_, v_ty) in &extra_tmps {
      sig_params.push(v_ty);
    }
    let sig_idx = self.intern_sig(sig_params, vec![val_ty]);

    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::LocalGet(cur_tmp));
    for &(tmp, _) in &extra_tmps {
      self.emit(Instruction::LocalGet(tmp));
    }
    self.emit(Instruction::LocalGet(fn_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::CallIndirect {
      type_index: sig_idx,
      table_index: 0,
    });
    let new_tmp = self.alloc_set(val_ty);

    if is_heap {
      let old_now = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(ref_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::LocalSet(old_now));

      self.emit(Instruction::LocalGet(ref_tmp));
      self.emit(Instruction::LocalGet(new_tmp));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit_dup_ptr(new_tmp);
      self.emit_drop_ptr(old_now);
    } else {
      self.emit(Instruction::LocalGet(ref_tmp));
      self.emit(Instruction::LocalGet(new_tmp));
      self.emit_store_slot(8, val_ty);
    }

    self.emit_drop_ptr(ref_tmp);
    self.emit(Instruction::LocalGet(new_tmp));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_option_or_result_or(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    recv_expr: &PerceusExpr,
    fb_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let recv_eff = self.effective_type(recv_expr);
    let fb_eff = self.effective_type(fb_expr);
    let recv_layout = self
      .registry
      .lookup_enum_spec(None, recv_eff.as_ref(), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("missing Option/Result layout for `{recv_eff:?}`")))?
      .clone();

    self.emit_expr(recv_expr)?;
    let r_loc = self.alloc_set(ValType::I32);
    self.emit_expr(fb_expr)?;
    let fb_loc = self.alloc_set(ValType::I32);

    if let Some(some_idx) = recv_layout.resolve_variant_index(&EdnTag::new("some"), None) {
      self.emit(Instruction::LocalGet(r_loc));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        self.emit_drop_ptr(fb_loc);
        self.emit(Instruction::LocalGet(r_loc));
      }
      self.emit(Instruction::Else);
      {
        self.emit_drop_ptr(r_loc);
        self.emit(Instruction::LocalGet(fb_loc));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    let ok_idx_in = recv_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let out_layout = self
      .registry
      .lookup_enum_spec(None, expr_ty, None)
      .or_else(|| self.registry.lookup_enum_spec(None, fb_eff.as_ref(), None))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("missing Result layout for `{expr_ty:?}`")))?
      .clone();
    let ok_idx_out = out_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let ok_ty = extract_applied_type_args(recv_eff.as_ref())
      .into_iter()
      .next()
      .or_else(|| extract_applied_type_args(expr_ty).into_iter().next())
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let ok_vt = wasm_val_type(ok_ty.as_ref());
    let ok_heap = classify_ownership(ok_ty.as_ref()).is_heap_managed() && ok_vt == ValType::I32;

    self.emit(Instruction::LocalGet(r_loc));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Const(ok_idx_in));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let ok_loc = self.alloc_local(ok_vt);
      let res_ptr = self.alloc_local(ValType::I32);
      if !matches!(ok_ty.as_ref(), CalcitTypeAnnotation::Never) {
        self.emit(Instruction::LocalGet(r_loc));
        self.emit_load_slot(EnumLayout::payload_offset(0), ok_vt);
        self.emit(Instruction::LocalSet(ok_loc));
        if ok_heap {
          self.emit_dup_ptr(ok_loc);
        }
      }
      self.emit_drop_ptr(r_loc);
      self.emit_drop_ptr(fb_loc);
      self.emit_alloc_header_into(res_ptr, out_layout.total_bytes, out_layout.kind_and_size);
      self.emit(Instruction::LocalGet(res_ptr));
      self.emit(Instruction::I32Const(ok_idx_out));
      self.emit(Instruction::I32Store(mem_i32(8)));
      if !matches!(ok_ty.as_ref(), CalcitTypeAnnotation::Never) {
        self.emit(Instruction::LocalGet(res_ptr));
        self.emit(Instruction::LocalGet(ok_loc));
        self.emit_store_slot(EnumLayout::payload_offset(0), ok_vt);
      }
      self.emit(Instruction::LocalGet(res_ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit_drop_ptr(r_loc);
      self.emit(Instruction::LocalGet(fb_loc));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_option_zip(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let a_eff = self.effective_type(a_expr);
    let b_eff = self.effective_type(b_expr);
    let a_ty = extract_applied_type_args(a_eff.as_ref())
      .into_iter()
      .next()
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let b_ty = extract_applied_type_args(b_eff.as_ref())
      .into_iter()
      .next()
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let tuple_ty = CalcitTypeAnnotation::Tuple(Arc::new(vec![a_ty.clone(), b_ty.clone()]));
    let out_opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![Arc::new(tuple_ty.clone())]));

    let a_layout = self
      .registry
      .lookup_enum_spec(None, a_eff.as_ref(), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("missing Option layout for `{a_eff:?}`")))?
      .clone();
    let b_layout = self
      .registry
      .lookup_enum_spec(None, b_eff.as_ref(), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("missing Option layout for `{b_eff:?}`")))?
      .clone();
    let out_layout = self
      .registry
      .lookup_enum_spec(None, expr_ty, None)
      .or_else(|| self.registry.lookup_enum_spec(None, &out_opt_ty, None))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("missing Option<Tuple> layout for `{expr_ty:?}`")))?
      .clone();
    let tuple_layout = self.resolve_struct_layout(None, &tuple_ty, None)?;

    let a_some_idx = a_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
    let b_some_idx = b_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
    let out_some_idx = out_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
    let out_none_idx = out_layout.resolve_variant_index(&EdnTag::new("none"), None).unwrap_or(1) as i32;

    let a_vt = wasm_val_type(a_ty.as_ref());
    let a_heap = classify_ownership(a_ty.as_ref()).is_heap_managed() && a_vt == ValType::I32;
    let b_vt = wasm_val_type(b_ty.as_ref());
    let b_heap = classify_ownership(b_ty.as_ref()).is_heap_managed() && b_vt == ValType::I32;

    self.emit_expr(a_expr)?;
    let a_loc = self.alloc_set(ValType::I32);
    self.emit_expr(b_expr)?;
    let b_loc = self.alloc_set(ValType::I32);

    self.emit(Instruction::LocalGet(a_loc));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Const(a_some_idx));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::LocalGet(b_loc));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Const(b_some_idx));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::I32And);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let va_loc = self.alloc_local(a_vt);
      let vb_loc = self.alloc_local(b_vt);
      if !matches!(a_ty.as_ref(), CalcitTypeAnnotation::Never) {
        self.emit(Instruction::LocalGet(a_loc));
        self.emit_load_slot(EnumLayout::payload_offset(0), a_vt);
        self.emit(Instruction::LocalSet(va_loc));
        if a_heap {
          self.emit_dup_ptr(va_loc);
        }
      }
      if !matches!(b_ty.as_ref(), CalcitTypeAnnotation::Never) {
        self.emit(Instruction::LocalGet(b_loc));
        self.emit_load_slot(EnumLayout::payload_offset(0), b_vt);
        self.emit(Instruction::LocalSet(vb_loc));
        if b_heap {
          self.emit_dup_ptr(vb_loc);
        }
      }
      self.emit_drop_ptr(a_loc);
      self.emit_drop_ptr(b_loc);

      let tup_ptr = self.emit_alloc_header(tuple_layout.total_bytes, tuple_layout.kind_and_size);
      if tuple_layout.base_key == "calcit.core/Tuple" {
        self.emit(Instruction::LocalGet(tup_ptr));
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Store(mem_i32(8)));
        self.emit(Instruction::LocalGet(tup_ptr));
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Store(mem_i32(12)));
      }
      self.emit(Instruction::LocalGet(tup_ptr));
      self.emit(Instruction::LocalGet(va_loc));
      self.emit_store_slot(tuple_layout.field_offset(0), tuple_layout.fields[0].val_type);
      self.emit(Instruction::LocalGet(tup_ptr));
      self.emit(Instruction::LocalGet(vb_loc));
      self.emit_store_slot(tuple_layout.field_offset(1), tuple_layout.fields[1].val_type);

      let out_ptr = self.alloc_local(ValType::I32);
      self.emit_alloc_header_into(out_ptr, out_layout.total_bytes, out_layout.kind_and_size);
      self.emit(Instruction::LocalGet(out_ptr));
      self.emit(Instruction::I32Const(out_some_idx));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(out_ptr));
      self.emit(Instruction::LocalGet(tup_ptr));
      self.emit(Instruction::I32Store(mem_i32(16)));
      self.emit(Instruction::LocalGet(out_ptr));
    }
    self.emit(Instruction::Else);
    {
      self.emit_drop_ptr(a_loc);
      self.emit_drop_ptr(b_loc);
      let out_ptr = self.alloc_local(ValType::I32);
      self.emit_alloc_header_into(out_ptr, out_layout.total_bytes, out_layout.kind_and_size);
      self.emit(Instruction::LocalGet(out_ptr));
      self.emit(Instruction::I32Const(out_none_idx));
      self.emit(Instruction::I32Store(mem_i32(8)));
      self.emit(Instruction::LocalGet(out_ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_option_ok_or(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    opt_expr: &PerceusExpr,
    err_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let opt_eff = self.effective_type(opt_expr);
    let ok_ty = extract_applied_type_args(opt_eff.as_ref())
      .into_iter()
      .next()
      .or_else(|| extract_applied_type_args(expr_ty).into_iter().next())
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Never));
    let err_ty = self.effective_type(err_expr);
    let res_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Result"), Arc::new(vec![ok_ty.clone(), err_ty.clone()]));
    let opt_layout = self
      .registry
      .lookup_enum_spec(None, opt_eff.as_ref(), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("missing Option layout for `{opt_eff:?}`")))?
      .clone();
    let res_layout = self
      .registry
      .lookup_enum_spec(None, expr_ty, None)
      .or_else(|| self.registry.lookup_enum_spec(None, &res_ty, None))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("missing Result layout for `{res_ty:?}`")))?
      .clone();
    let some_idx = opt_layout.resolve_variant_index(&EdnTag::new("some"), None).unwrap_or(0) as i32;
    let ok_idx = res_layout.resolve_variant_index(&EdnTag::new("ok"), None).unwrap_or(0) as i32;
    let err_idx = res_layout.resolve_variant_index(&EdnTag::new("err"), None).unwrap_or(1) as i32;
    let ok_vt = wasm_val_type(ok_ty.as_ref());
    let ok_heap = classify_ownership(ok_ty.as_ref()).is_heap_managed() && ok_vt == ValType::I32;
    let err_vt = wasm_val_type(err_ty.as_ref());
    let err_heap = classify_ownership(err_ty.as_ref()).is_heap_managed() && err_vt == ValType::I32;

    self.emit_expr(opt_expr)?;
    let opt_loc = self.alloc_set(ValType::I32);
    self.emit_expr(err_expr)?;
    let err_loc = self.alloc_set(err_vt);

    self.emit(Instruction::LocalGet(opt_loc));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Const(some_idx));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let ok_loc = self.alloc_local(ok_vt);
      let res_ptr = self.alloc_local(ValType::I32);
      if !matches!(ok_ty.as_ref(), CalcitTypeAnnotation::Never) {
        self.emit(Instruction::LocalGet(opt_loc));
        match ok_vt {
          ValType::F64 => self.emit(Instruction::F64Load(mem_f64(16))),
          _ => self.emit(Instruction::I32Load(mem_i32(16))),
        }
        self.emit(Instruction::LocalSet(ok_loc));
        if ok_heap {
          self.emit_dup_ptr(ok_loc);
        }
      }
      self.emit_drop_ptr(opt_loc);
      if err_heap {
        self.emit_drop_ptr(err_loc);
      }
      self.emit_alloc_header_into(res_ptr, res_layout.total_bytes, res_layout.kind_and_size);
      self.emit(Instruction::LocalGet(res_ptr));
      self.emit(Instruction::I32Const(ok_idx));
      self.emit(Instruction::I32Store(mem_i32(8)));
      if !matches!(ok_ty.as_ref(), CalcitTypeAnnotation::Never) {
        self.emit(Instruction::LocalGet(res_ptr));
        self.emit(Instruction::LocalGet(ok_loc));
        match ok_vt {
          ValType::F64 => self.emit(Instruction::F64Store(mem_f64(16))),
          _ => self.emit(Instruction::I32Store(mem_i32(16))),
        }
      }
      self.emit(Instruction::LocalGet(res_ptr));
    }
    self.emit(Instruction::Else);
    {
      let res_ptr = self.alloc_local(ValType::I32);
      self.emit_drop_ptr(opt_loc);
      self.emit_alloc_header_into(res_ptr, res_layout.total_bytes, res_layout.kind_and_size);
      self.emit(Instruction::LocalGet(res_ptr));
      self.emit(Instruction::I32Const(err_idx));
      self.emit(Instruction::I32Store(mem_i32(8)));
      if !matches!(err_ty.as_ref(), CalcitTypeAnnotation::Never) {
        self.emit(Instruction::LocalGet(res_ptr));
        self.emit(Instruction::LocalGet(err_loc));
        match err_vt {
          ValType::F64 => self.emit(Instruction::F64Store(mem_f64(16))),
          _ => self.emit(Instruction::I32Store(mem_i32(16))),
        }
      }
      self.emit(Instruction::LocalGet(res_ptr));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_option_result_combinator(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    receiver: &PerceusExpr,
    method: &str,
    cb_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let recv_eff = self.effective_type(receiver);
    let in_layout = self.resolve_enum_layout(None, recv_eff.as_ref(), None)?;
    let out_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let is_opt = in_layout.resolve_variant_index(&EdnTag::new("some"), None).is_some();

    self.emit_expr(receiver)?;
    let r_tmp = self.alloc_set(ValType::I32);

    self.emit_expr(cb_expr)?;
    let fn_tmp = self.alloc_set(ValType::I32);

    if method == "filter" {
      let some_idx = in_layout
        .resolve_variant_index(&EdnTag::new("some"), None)
        .ok_or_else(|| PerceusCodegenError::new(self.owner, "`.filter` requires Option"))?;
      let none_idx = in_layout
        .resolve_variant_index(&EdnTag::new("none"), None)
        .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option missing `:none`"))?;
      let (p_ty, p_own) = in_layout.variants[some_idx].payloads[0];
      let sig_idx = self.intern_sig(vec![ValType::I32, p_ty], vec![ValType::I32]);

      self.emit(Instruction::LocalGet(r_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::I32Const(some_idx as i32));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        let v_tmp = self.alloc_local(p_ty);
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit_load_slot(EnumLayout::payload_offset(0), p_ty);
        self.emit(Instruction::LocalSet(v_tmp));
        if p_own.is_heap_managed() && p_ty == ValType::I32 {
          self.emit_dup_ptr(v_tmp);
        }
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
        self.emit(Instruction::If(BlockType::Result(ValType::I32)));
        self.block_depth += 1;
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit(Instruction::Else);
        {
          self.emit_drop_ptr(r_tmp);
          let ptr = self.emit_alloc_header(out_layout.total_bytes, out_layout.kind_and_size);
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::I32Const(none_idx as i32));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(ptr));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::Else);
      {
        self.emit_drop_ptr(fn_tmp);
        self.emit(Instruction::LocalGet(r_tmp));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    let (active_tag, passive_tag) = match (is_opt, method) {
      (true, "or-else") => ("none", "some"),
      (true, _) => ("some", "none"),
      (false, "map-err" | "or-else") => ("err", "ok"),
      (false, _) => ("ok", "err"),
    };
    let in_active_idx = in_layout
      .resolve_variant_index(&EdnTag::new(active_tag), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("missing `:{active_tag}` on `{method}`")))?;
    let in_passive_idx = in_layout
      .resolve_variant_index(&EdnTag::new(passive_tag), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("missing `:{passive_tag}` on `{method}`")))?;
    let out_active_idx = out_layout.resolve_variant_index(&EdnTag::new(active_tag), None).unwrap_or(0);
    let out_passive_idx = out_layout.resolve_variant_index(&EdnTag::new(passive_tag), None).unwrap_or(1);

    let wraps_result = matches!(method, "map" | "map-err");
    let cb_ret_ty = if wraps_result {
      out_layout.variants[out_active_idx]
        .payloads
        .first()
        .map(|&(vt, _)| vt)
        .unwrap_or(ValType::I32)
    } else {
      ValType::I32
    };

    self.emit(Instruction::LocalGet(r_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Const(in_active_idx as i32));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let cb_takes_zero_args = method == "or-else"
        && self
          .effective_type(cb_expr)
          .resolve_to_fn()
          .is_none_or(|sig| sig.arg_types.is_empty());
      if in_layout.variants[in_active_idx].payloads.is_empty() || cb_takes_zero_args {
        // Option.or-else on `:none` and Result.or-else on `:err`: 0-arg thunk `() -> Option<T> / Result<T, E>`
        let sig_idx = self.intern_sig(vec![ValType::I32], vec![ValType::I32]);
        self.emit_drop_ptr(r_tmp);
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
      } else {
        let (in_p_ty, in_p_own) = in_layout.variants[in_active_idx].payloads[0];
        let sig_idx = self.intern_sig(vec![ValType::I32, in_p_ty], vec![cb_ret_ty]);
        let v_tmp = self.alloc_local(in_p_ty);
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit_load_slot(EnumLayout::payload_offset(0), in_p_ty);
        self.emit(Instruction::LocalSet(v_tmp));
        if in_p_own.is_heap_managed() && in_p_ty == ValType::I32 {
          self.emit_dup_ptr(v_tmp);
        }
        self.emit_drop_ptr(r_tmp);

        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
        if wraps_result {
          let mapped_tmp = self.alloc_set(cb_ret_ty);
          let ptr = self.emit_alloc_header(out_layout.total_bytes, out_layout.kind_and_size);
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::I32Const(out_active_idx as i32));
          self.emit(Instruction::I32Store(mem_i32(8)));
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::LocalGet(mapped_tmp));
          self.emit_store_slot(EnumLayout::payload_offset(0), cb_ret_ty);
          self.emit(Instruction::LocalGet(ptr));
        }
      }
    }
    self.emit(Instruction::Else);
    {
      self.emit_drop_ptr(fn_tmp);
      if in_layout.variants[in_passive_idx].payloads.is_empty() {
        self.emit_drop_ptr(r_tmp);
        let ptr = self.emit_alloc_header(out_layout.total_bytes, out_layout.kind_and_size);
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::I32Const(out_passive_idx as i32));
        self.emit(Instruction::I32Store(mem_i32(8)));
        self.emit(Instruction::LocalGet(ptr));
      } else {
        let (p_ty, p_own) = in_layout.variants[in_passive_idx].payloads[0];
        let v_tmp = self.alloc_local(p_ty);
        self.emit(Instruction::LocalGet(r_tmp));
        self.emit_load_slot(EnumLayout::payload_offset(0), p_ty);
        self.emit(Instruction::LocalSet(v_tmp));
        if p_own.is_heap_managed() && p_ty == ValType::I32 {
          self.emit_dup_ptr(v_tmp);
        }
        self.emit_drop_ptr(r_tmp);

        let ptr = self.emit_alloc_header(out_layout.total_bytes, out_layout.kind_and_size);
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::I32Const(out_passive_idx as i32));
        self.emit(Instruction::I32Store(mem_i32(8)));
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::LocalGet(v_tmp));
        self.emit_store_slot(EnumLayout::payload_offset(0), p_ty);
        self.emit(Instruction::LocalGet(ptr));
      }
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_option_foldl(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    opt_expr: &PerceusExpr,
    init_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let opt_eff = self.effective_type(opt_expr);
    let in_layout = self.resolve_enum_layout(None, opt_eff.as_ref(), None)?;
    let some_idx = in_layout
      .resolve_variant_index(&EdnTag::new("some"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "`.foldl` requires Option"))?;
    let init_eff = self.effective_type(init_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff.resolve_to_fn();

    let mut acc_ty = merge_type_evidence(&Arc::new(expr_ty.clone()), &init_eff);
    if let Some(sig) = &fn_sig {
      acc_ty = merge_type_evidence(&acc_ty, &sig.return_type);
      if let Some(p0) = sig.arg_types.first() {
        acc_ty = merge_type_evidence(&acc_ty, p0);
      }
    }
    let acc_vt = wasm_val_type(acc_ty.as_ref());
    let acc_heap = classify_ownership(acc_ty.as_ref()).is_heap_managed() && acc_vt == ValType::I32;

    self.emit_expr(opt_expr)?;
    let opt_tmp = self.alloc_set(ValType::I32);
    self.emit_expr_coerced(init_expr, acc_ty.as_ref())?;
    let acc_tmp = self.alloc_set(acc_vt);
    if init_expr.borrowed && acc_heap {
      self.emit_dup_ptr(acc_tmp);
    }
    self.emit_expr(fn_expr)?;
    let fn_tmp = self.alloc_set(ValType::I32);

    self.emit(Instruction::LocalGet(opt_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::I32Const(some_idx as i32));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(acc_vt)));
    self.block_depth += 1;
    if in_layout.variants[some_idx].payloads.is_empty() {
      // `Option<Never>` cannot hold `:some` at runtime.
      if !opt_expr.borrowed {
        self.emit_drop_ptr(opt_tmp);
      }
      if !fn_expr.borrowed {
        self.emit_drop_ptr(fn_tmp);
      }
      if acc_heap {
        self.emit_drop_ptr(acc_tmp);
      }
      self.emit(Instruction::Unreachable);
    } else {
      let (p_vt, p_own) = in_layout.variants[some_idx].payloads[0];
      let sig_idx = self.intern_sig(vec![ValType::I32, acc_vt, p_vt], vec![acc_vt]);
      let v_tmp = self.alloc_local(p_vt);
      self.emit(Instruction::LocalGet(opt_tmp));
      self.emit_load_slot(EnumLayout::payload_offset(0), p_vt);
      self.emit(Instruction::LocalSet(v_tmp));
      if p_own.is_heap_managed() && p_vt == ValType::I32 {
        self.emit_dup_ptr(v_tmp);
      }
      if !opt_expr.borrowed {
        self.emit_drop_ptr(opt_tmp);
      }
      if fn_expr.borrowed {
        self.emit_dup_ptr(fn_tmp);
      }
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(acc_tmp));
      self.emit(Instruction::LocalGet(v_tmp));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
    }
    self.emit(Instruction::Else);
    {
      if !opt_expr.borrowed {
        self.emit_drop_ptr(opt_tmp);
      }
      if !fn_expr.borrowed {
        self.emit_drop_ptr(fn_tmp);
      }
      self.emit(Instruction::LocalGet(acc_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    Ok(())
  }
}
