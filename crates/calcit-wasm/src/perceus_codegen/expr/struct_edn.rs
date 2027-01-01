//! Struct reflection, `update`, and Cirru EDN decoding lowering for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  fn extract_inlineable_update_lambda(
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

  fn emit_inlined_update_lambda_call(&mut self, func: &PerceusFn, arg_locals: &[(u32, ValType)]) -> Result<(), PerceusCodegenError> {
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

  pub(in crate::perceus_codegen) fn emit_struct_to_map(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    struct_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let s_eff = self.effective_type(struct_expr);
    let s_layout = self.resolve_struct_layout(None, s_eff.as_ref(), None)?;
    let out_v_ty = extract_map_kv_types(expr_ty).map(|(_, vt)| vt).unwrap_or_else(|| {
      s_layout
        .fields
        .first()
        .map(|f| f.ty.clone())
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Any))
    });
    let boxes_to_any = matches!(out_v_ty.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic);
    let out_v_vt = if boxes_to_any {
      ValType::I32
    } else {
      wasm_val_type(out_v_ty.as_ref())
    };
    let out_v_heap = boxes_to_any || (classify_ownership(out_v_ty.as_ref()).is_heap_managed() && out_v_vt == ValType::I32);

    self.emit_expr(struct_expr)?;
    let s_tmp = self.alloc_set(ValType::I32);

    let desc_id = map_desc_id(false, out_v_heap);
    let cap = s_layout.fields.len() as i32;
    let total_bytes = collection_hashed_total_bytes(cap, 4);
    let size_tag = compute_header_size_tag(total_bytes);
    let kind_and_size = (size_tag << 16) | (desc_id & 0xFFFF);

    let mut map_ptr = self.emit_alloc_header(total_bytes, kind_and_size);
    self.emit(Instruction::LocalGet(map_ptr));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(map_ptr));
    self.emit(Instruction::I32Const(cap));
    self.emit(Instruction::I32Store(mem_i32(12)));
    if cap > HASH_INDEX_THRESHOLD {
      self.emit(Instruction::LocalGet(map_ptr));
      self.emit(Instruction::I32Const(cap));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::Call(FN_HASHED_COLL_INIT_TRAILER));
    }

    let effective_val_ty = if boxes_to_any {
      CalcitTypeAnnotation::Any
    } else {
      out_v_ty.as_ref().clone()
    };

    for (fi, f) in s_layout.fields.iter().enumerate() {
      let k_local = self.alloc_local(ValType::I32);
      let tid = s_layout.field_tag_ids.get(fi).copied().unwrap_or(0);
      self.emit(Instruction::I32Const(tid));
      self.emit(Instruction::LocalSet(k_local));

      let raw_v = self.alloc_local(f.val_type);
      self.emit(Instruction::LocalGet(s_tmp));
      self.emit_load_slot(s_layout.field_offset(fi), f.val_type);
      self.emit(Instruction::LocalSet(raw_v));
      if f.ownership.is_heap_managed() && f.val_type == ValType::I32 {
        self.emit_dup_ptr(raw_v);
      }

      let v_local = if boxes_to_any && !matches!(f.ty.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic) {
        let any_tag = self.registry.lookup_any_type_id(f.ty.as_ref(), "").unwrap_or(0);
        let is_h = f.ownership.is_heap_managed() && f.val_type == ValType::I32;
        let bx = self.emit_alloc_header(BOXED_EXISTENTIAL_BYTES, ANY_KIND_AND_SIZE);
        self.emit(Instruction::LocalGet(bx));
        self.emit(Instruction::I32Const(any_tag));
        self.emit(Instruction::I32Store(mem_i32(8)));
        self.emit(Instruction::LocalGet(bx));
        self.emit(Instruction::I32Const(i32::from(is_h)));
        self.emit(Instruction::I32Store(mem_i32(12)));
        self.emit(Instruction::LocalGet(bx));
        self.emit(Instruction::LocalGet(raw_v));
        self.emit_store_slot(16, f.val_type);
        bx
      } else {
        raw_v
      };

      map_ptr = self.emit_map_put_kv(map_ptr, k_local, v_local, &CalcitTypeAnnotation::Tag, &effective_val_ty, false)?;
    }

    self.emit_drop_ptr(s_tmp);
    self.emit(Instruction::LocalGet(map_ptr));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_struct_get_name(&mut self, struct_expr: &PerceusExpr) -> Result<(), PerceusCodegenError> {
    let s_eff = self.effective_type(struct_expr);
    let s_layout = self.resolve_struct_layout(None, s_eff.as_ref(), None)?;
    let name_tag_id = s_layout.short_name_tag_id;
    self.emit_expr(struct_expr)?;
    self.emit(Instruction::Call(FN_RC_DROP));
    self.emit(Instruction::I32Const(name_tag_id));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_struct_field_tag(
    &mut self,
    struct_expr: &PerceusExpr,
    idx_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let s_eff = self.effective_type(struct_expr);
    let s_layout = self.resolve_struct_layout(None, s_eff.as_ref(), None)?;
    let field_tag_ids = s_layout.field_tag_ids.clone();

    self.emit_expr(struct_expr)?;
    let s_tmp = self.alloc_set(ValType::I32);
    self.emit_expr(idx_expr)?;
    let idx_f64 = self.alloc_set(ValType::F64);

    let len_const = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(field_tag_ids.len() as i32));
    self.emit(Instruction::LocalSet(len_const));
    let idx_tmp = self.emit_checked_list_index(idx_f64, len_const);

    let out = self.alloc_local(ValType::I32);
    let mut opened = 0usize;
    for (fi, &tid) in field_tag_ids.iter().enumerate() {
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(fi as i32));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::I32Const(tid));
      self.emit(Instruction::LocalSet(out));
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

  pub(in crate::perceus_codegen) fn emit_struct_matches(
    &mut self,
    a_expr: &PerceusExpr,
    b_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let a_eff = self.effective_type(a_expr);
    let b_eff = self.effective_type(b_expr);
    let a_vt = wasm_val_type(a_eff.as_ref());
    let b_vt = wasm_val_type(b_eff.as_ref());
    let a_heap = effective_ownership(a_expr.ownership, a_eff.as_ref()).is_heap_managed() && a_vt == ValType::I32;
    let b_heap = effective_ownership(b_expr.ownership, b_eff.as_ref()).is_heap_managed() && b_vt == ValType::I32;

    self.emit_expr(a_expr)?;
    let a_tmp = self.alloc_set(a_vt);
    self.emit_expr(b_expr)?;
    let b_tmp = self.alloc_set(b_vt);

    let is_struct_def_ty = |t: &CalcitTypeAnnotation| -> bool {
      matches!(t, CalcitTypeAnnotation::StructDef(_))
        || matches!(t, CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::StructDef))
    };
    let is_any_struct_ty = |t: &CalcitTypeAnnotation| -> bool {
      matches!(t, CalcitTypeAnnotation::Dynamic | CalcitTypeAnnotation::Any)
        || matches!(t, CalcitTypeAnnotation::OpenFamily(calcit_core::OpenTypeFamily::Struct))
        || t.resolve_to_union().is_some()
    };

    // Helper: emit `struct_def_id` (0 if not a struct) for a runtime struct/StructDef operand.
    let emit_struct_def_id = |cg: &mut Self, eff: &CalcitTypeAnnotation, tmp: u32, is_heap: bool| -> Option<u32> {
      if let Ok(layout) = cg.resolve_struct_layout(None, eff, None) {
        let id_loc = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::I32Const(layout.struct_def_id));
        cg.emit(Instruction::LocalSet(id_loc));
        return Some(id_loc);
      }
      if is_struct_def_ty(eff) {
        return Some(tmp);
      }
      if is_heap && is_any_struct_ty(eff) {
        let desc = cg.alloc_local(ValType::I32);
        let id_loc = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::LocalSet(id_loc));
        cg.emit(Instruction::LocalGet(tmp));
        cg.emit(Instruction::I32Load(mem_i32(4)));
        cg.emit(Instruction::I32Const(0xFFFF));
        cg.emit(Instruction::I32And);
        cg.emit(Instruction::LocalSet(desc));
        let layouts: Vec<(i32, i32)> = cg.registry.structs.iter().map(|s| (s.desc_id, s.struct_def_id)).collect();
        for (d_id, s_id) in layouts {
          cg.emit(Instruction::LocalGet(desc));
          cg.emit(Instruction::I32Const(d_id));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Empty));
          cg.block_depth += 1;
          cg.emit(Instruction::I32Const(s_id));
          cg.emit(Instruction::LocalSet(id_loc));
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
        }
        return Some(id_loc);
      }
      None
    };

    let res_local = self.alloc_local(ValType::I32);
    let a_id_opt = emit_struct_def_id(self, a_eff.as_ref(), a_tmp, a_heap);
    let b_id_opt = emit_struct_def_id(self, b_eff.as_ref(), b_tmp, b_heap);
    if let (Some(a_id), Some(b_id)) = (a_id_opt, b_id_opt) {
      self.emit(Instruction::LocalGet(a_id));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::LocalGet(a_id));
      self.emit(Instruction::LocalGet(b_id));
      self.emit(Instruction::I32Eq);
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalSet(res_local));
    } else {
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(res_local));
    }

    if a_heap {
      self.emit_drop_ptr(a_tmp);
    }
    if b_heap {
      self.emit_drop_ptr(b_tmp);
    }
    self.emit(Instruction::LocalGet(res_local));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_struct_definition(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    struct_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let s_eff = self.effective_type(struct_expr);
    let s_layout = self.resolve_struct_layout(None, s_eff.as_ref(), None)?;
    let def_id = s_layout.struct_def_id;
    let opt_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let some_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("some"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:some`"))?;
    let none_idx = opt_layout
      .resolve_variant_index(&EdnTag::new("none"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Option layout missing `:none`"))?;

    self.emit_expr(struct_expr)?;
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

  pub(in crate::perceus_codegen) fn emit_struct_contains_field(
    &mut self,
    struct_expr: &PerceusExpr,
    key_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let s_eff = self.effective_type(struct_expr);
    let k_eff = self.effective_type(key_expr);
    let k_vt = wasm_val_type(k_eff.as_ref());
    let k_heap = effective_ownership(key_expr.ownership, k_eff.as_ref()).is_heap_managed() && k_vt == ValType::I32;
    let s_layout = self.resolve_struct_layout(None, s_eff.as_ref(), None)?;
    let field_tag_ids = s_layout.field_tag_ids.clone();

    self.emit_expr(struct_expr)?;
    let s_tmp = self.alloc_set(ValType::I32);
    self.emit_expr(key_expr)?;
    let k_tmp = self.alloc_set(k_vt);

    self.emit_drop_ptr(s_tmp);
    if k_heap {
      self.emit_drop_ptr(k_tmp);
    }

    if !matches!(k_eff.as_ref(), CalcitTypeAnnotation::Tag) {
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }

    if field_tag_ids.is_empty() {
      self.emit(Instruction::I32Const(0));
      return Ok(());
    }
    for (i, &tid) in field_tag_ids.iter().enumerate() {
      self.emit(Instruction::LocalGet(k_tmp));
      self.emit(Instruction::I32Const(tid));
      self.emit(Instruction::I32Eq);
      if i > 0 {
        self.emit(Instruction::I32Or);
      }
    }
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_struct_try_with(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    args: &[PerceusExpr],
  ) -> Result<(), PerceusCodegenError> {
    if args.len() < 3 || !(args.len() - 1).is_multiple_of(2) {
      return Err(PerceusCodegenError::new(
        self.owner,
        format!(
          "`&struct:try-with` expects a struct and one or more key/value pairs, got {} argument(s)",
          args.len()
        ),
      ));
    }
    let res_layout = self.resolve_enum_layout(None, expr_ty, None)?;
    let ok_idx = res_layout
      .resolve_variant_index(&EdnTag::new("ok"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Result layout missing `:ok` variant"))?;
    let err_idx = res_layout
      .resolve_variant_index(&EdnTag::new("err"), None)
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Result layout missing `:err` variant"))?;
    let ok_payload_vt = res_layout.variants[ok_idx]
      .payloads
      .first()
      .map(|(vt, _)| *vt)
      .unwrap_or(ValType::I32);

    let s_eff = self.effective_type(&args[0]);
    let s_vt = wasm_val_type(s_eff.as_ref());
    let s_heap = effective_ownership(args[0].ownership, s_eff.as_ref()).is_heap_managed() && s_vt == ValType::I32;

    self.emit_expr(&args[0])?;
    let cur_struct = self.alloc_set(s_vt);

    let pair_count = (args.len() - 1) / 2;
    struct PairTmp {
      k_local: u32,
      k_eff: Arc<CalcitTypeAnnotation>,
      k_heap: bool,
      v_local: u32,
      v_eff: Arc<CalcitTypeAnnotation>,
      v_vt: ValType,
      v_heap: bool,
    }
    let mut pairs = Vec::with_capacity(pair_count);
    for j in 0..pair_count {
      let k_expr = &args[1 + j * 2];
      let v_expr = &args[2 + j * 2];
      let k_eff = self.effective_type(k_expr);
      let k_vt = wasm_val_type(k_eff.as_ref());
      let k_heap = effective_ownership(k_expr.ownership, k_eff.as_ref()).is_heap_managed() && k_vt == ValType::I32;
      let v_eff = self.effective_type(v_expr);
      let v_vt = wasm_val_type(v_eff.as_ref());
      let v_heap = effective_ownership(v_expr.ownership, v_eff.as_ref()).is_heap_managed() && v_vt == ValType::I32;

      self.emit_expr(k_expr)?;
      let k_local = self.alloc_set(k_vt);

      self.emit_expr(v_expr)?;
      let v_local = self.alloc_set(v_vt);

      pairs.push(PairTmp {
        k_local,
        k_eff,
        k_heap,
        v_local,
        v_eff,
        v_vt,
        v_heap,
      });
    }

    let emit_result_err = |cg: &mut Self, msg: &[u8]| {
      let (src_addr, byte_len) = cg.registry.lookup_string(msg);
      cg.emit(Instruction::I32Const(src_addr));
      cg.emit(Instruction::I32Const(byte_len));
      cg.emit(Instruction::Call(FN_STR_FROM_RODATA));
      let msg_ptr = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::LocalSet(msg_ptr));

      let ptr = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::I32Const(res_layout.total_bytes));
      cg.emit(Instruction::Call(FN_ALLOC));
      cg.emit(Instruction::LocalTee(ptr));
      cg.emit(Instruction::I32Const(res_layout.kind_and_size));
      cg.emit(Instruction::I32Store(mem_i32(4)));
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::I32Const(err_idx as i32));
      cg.emit(Instruction::I32Store(mem_i32(8)));
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(msg_ptr));
      cg.emit_store_slot(EnumLayout::payload_offset(0), ValType::I32);
      cg.emit(Instruction::LocalGet(ptr));
    };

    let drop_pairs = |cg: &mut Self, pairs: &[PairTmp]| {
      for p in pairs {
        if p.k_heap {
          cg.emit(Instruction::LocalGet(p.k_local));
          cg.emit(Instruction::Call(FN_RC_DROP));
        }
        if p.v_heap {
          cg.emit(Instruction::LocalGet(p.v_local));
          cg.emit(Instruction::Call(FN_RC_DROP));
        }
      }
    };

    let s_def_opt = match s_eff.as_ref() {
      CalcitTypeAnnotation::Struct(_, _) | CalcitTypeAnnotation::TypeRef(_, _) => s_eff.resolve_to_struct(),
      _ => None,
    };
    let s_layout_opt = s_def_opt
      .as_ref()
      .and_then(|_| self.resolve_struct_layout(None, s_eff.as_ref(), None).ok())
      .filter(|layout| layout.base_key != "calcit.core/Tuple");
    let (Some(s_def), Some(s_layout)) = (s_def_opt, s_layout_opt) else {
      if s_heap {
        self.emit_drop_ptr(cur_struct);
      }
      drop_pairs(self, &pairs);
      emit_result_err(self, b"&struct:try-with requires a struct value as prototype");
      return Ok(());
    };
    let applied_args = extract_applied_type_args(s_eff.as_ref());
    let mut generic_bindings: HashMap<Arc<str>, Arc<CalcitTypeAnnotation>> = HashMap::new();
    for (g, arg) in s_def.generics.iter().zip(applied_args.iter()) {
      generic_bindings.insert(g.clone(), arg.clone());
    }
    let semantic_field_types: Vec<Arc<CalcitTypeAnnotation>> = s_layout
      .fields
      .iter()
      .map(|f| {
        s_def
          .fields
          .iter()
          .position(|sf| sf == &f.tag)
          .and_then(|pos| s_def.field_types.get(pos))
          .map(|ft| {
            if generic_bindings.is_empty() {
              ft.clone()
            } else {
              ft.substitute_type_vars(&generic_bindings)
            }
          })
          .unwrap_or_else(|| f.ty.clone())
      })
      .collect();

    if pairs
      .iter()
      .any(|p| !matches!(p.k_eff.as_ref(), CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::String))
    {
      if s_heap {
        self.emit_drop_ptr(cur_struct);
      }
      drop_pairs(self, &pairs);
      emit_result_err(self, b"&struct:try-with requires field in string/tag");
      return Ok(());
    }

    // Track error code: 0 = ok, 1 = unexpected field, 2 = field type mismatch.
    let err_code = self.alloc_local(ValType::I32);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(err_code));

    self.emit(Instruction::Block(BlockType::Empty));
    for p in &pairs {
      self.emit(Instruction::Block(BlockType::Empty));
      for (f_idx, field) in s_layout.fields.iter().enumerate() {
        if matches!(p.k_eff.as_ref(), CalcitTypeAnnotation::Tag) {
          self.emit(Instruction::LocalGet(p.k_local));
          self.emit(Instruction::I32Const(s_layout.field_tag_ids[f_idx]));
          self.emit(Instruction::I32Eq);
        } else {
          let (f_addr, f_len) = self.registry.lookup_string(field.tag.ref_str().as_bytes());
          self.emit(Instruction::I32Const(f_addr));
          self.emit(Instruction::I32Const(f_len));
          self.emit(Instruction::Call(FN_STR_FROM_RODATA));
          let f_str = self.alloc_local(ValType::I32);
          self.emit(Instruction::LocalTee(f_str));
          self.emit(Instruction::LocalGet(p.k_local));
          self.emit(Instruction::Call(FN_STR_EQ_BORROW));
          let eq_tmp = self.alloc_set(ValType::I32);
          self.emit_drop_ptr(f_str);
          self.emit(Instruction::LocalGet(eq_tmp));
        }
        self.emit(Instruction::If(BlockType::Empty));
        let semantic_ty = &semantic_field_types[f_idx];
        let compatible = p.v_vt == field.val_type
          && (matches!(semantic_ty.as_ref(), CalcitTypeAnnotation::Dynamic)
            || (!semantic_ty.contains_type_var() && p.v_eff.as_ref().is_proven_for(semantic_ty.as_ref())));
        if compatible {
          let dst_ptr = emit_alloc_const_header(self, s_layout.total_bytes, s_layout.kind_and_size);

          for (i, fld) in s_layout.fields.iter().enumerate() {
            let offset = s_layout.field_offset(i);
            if i == f_idx {
              self.emit(Instruction::LocalGet(dst_ptr));
              self.emit(Instruction::LocalGet(p.v_local));
              if fld.ownership.is_heap_managed() {
                self.emit(Instruction::Call(FN_RC_DUP));
                self.emit(Instruction::LocalGet(p.v_local));
              }
              self.emit_store_slot(offset, fld.val_type);
            } else {
              self.emit(Instruction::LocalGet(dst_ptr));
              self.emit(Instruction::LocalGet(cur_struct));
              self.emit_load_slot(offset, fld.val_type);
              if fld.ownership.is_heap_managed() {
                let copy_tmp = self.alloc_local(ValType::I32);
                self.emit(Instruction::LocalTee(copy_tmp));
                self.emit(Instruction::Call(FN_RC_DUP));
                self.emit(Instruction::LocalGet(copy_tmp));
              }
              self.emit_store_slot(offset, fld.val_type);
            }
          }
          self.emit_drop_ptr(cur_struct);
          self.emit(Instruction::LocalGet(dst_ptr));
          self.emit(Instruction::LocalSet(cur_struct));
          // Matched and updated; break out of inner pair block to next pair.
          self.emit(Instruction::Br(1));
        } else {
          self.emit(Instruction::I32Const(2));
          self.emit(Instruction::LocalSet(err_code));
          // Type mismatch; break out of outer block.
          self.emit(Instruction::Br(2));
        }
        self.emit(Instruction::End);
      }
      // No field matched.
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::LocalSet(err_code));
      self.emit(Instruction::Br(1));
      self.emit(Instruction::End);
    }
    self.emit(Instruction::End);

    drop_pairs(self, &pairs);

    self.emit(Instruction::LocalGet(err_code));
    self.emit(Instruction::I32Eqz);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    // Ok(cur_struct)
    let ptr = emit_alloc_const_header(self, res_layout.total_bytes, res_layout.kind_and_size);
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::I32Const(ok_idx as i32));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::LocalGet(cur_struct));
    self.emit_store_slot(EnumLayout::payload_offset(0), ok_payload_vt);
    self.emit(Instruction::LocalGet(ptr));
    self.emit(Instruction::Else);
    // Error: drop cur_struct and emit Result :err
    self.emit_drop_ptr(cur_struct);
    self.emit(Instruction::LocalGet(err_code));
    self.emit(Instruction::I32Const(2));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    emit_result_err(self, b"&struct:try-with field type mismatch");
    self.emit(Instruction::Else);
    emit_result_err(self, b"&struct:try-with unexpected field");
    self.emit(Instruction::End);
    self.emit(Instruction::End);

    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_core_update(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    coll_expr: &PerceusExpr,
    key_expr: &PerceusExpr,
    fn_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let coll_eff = self.effective_type(coll_expr);
    let fn_eff = self.effective_type(fn_expr);
    let fn_sig = fn_eff
      .resolve_to_fn()
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "`update` requires a function callback"))?;

    if is_anonymous_enum_type_or_def(None, coll_eff.as_ref()) {
      let in_arg_ty = fn_sig
        .arg_types
        .first()
        .cloned()
        .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Any));
      let in_boxes_any = matches!(in_arg_ty.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic);
      let in_vt = wasm_val_type(in_arg_ty.as_ref());

      let ret_ty = fn_sig.return_type.clone();
      let ret_is_any = matches!(ret_ty.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic);
      let ret_vt = wasm_val_type(ret_ty.as_ref());
      let ret_is_heap = classify_ownership(ret_ty.as_ref()).is_heap_managed() && ret_vt == ValType::I32;
      let ret_any_tag = self.registry.lookup_any_type_id(ret_ty.as_ref(), "").unwrap_or(0);

      self.emit_expr(coll_expr)?;
      let src = self.alloc_set(ValType::I32);
      self.emit_expr(key_expr)?;
      let idx_f64 = self.alloc_set(ValType::F64);
      self.emit_expr(fn_expr)?;
      let fn_tmp = self.alloc_set(ValType::I32);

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

      // `update` on enum updates payload slots `1..=arity`; slot 0 is the tag.
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::Unreachable);
      self.emit(Instruction::End);
      self.block_depth -= 1;

      let slot_addr = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(src));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(slot_addr));

      let cb_arg = self.alloc_local(in_vt);
      if in_boxes_any {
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
        self.emit(Instruction::LocalSet(cb_arg));
      } else {
        self.emit(Instruction::LocalGet(slot_addr));
        self.emit_load_slot(24, in_vt);
        self.emit(Instruction::LocalSet(cb_arg));
        if in_vt == ValType::I32 {
          self.emit(Instruction::LocalGet(slot_addr));
          self.emit(Instruction::I32Load(mem_i32(20)));
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          self.emit_dup_ptr(cb_arg);
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
      }

      let sig_idx = self.intern_sig(vec![ValType::I32, in_vt], vec![ret_vt]);
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::LocalGet(cb_arg));
      self.emit(Instruction::LocalGet(fn_tmp));
      self.emit(Instruction::I32Load(mem_i32(8)));
      self.emit(Instruction::CallIndirect {
        type_index: sig_idx,
        table_index: 0,
      });
      let new_val = self.alloc_set(ret_vt);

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
          if ret_is_any && ret_vt == ValType::I32 {
            // Unpack returned DESC_ANY cell into the enum slot and drop the wrapper!
            self.emit(Instruction::LocalGet(new_val));
            self.emit(Instruction::I32Load(mem_i32(12)));
            self.emit(Instruction::If(BlockType::Empty));
            self.block_depth += 1;
            self.emit(Instruction::LocalGet(new_val));
            self.emit(Instruction::I32Load(mem_i32(16)));
            self.emit(Instruction::Call(FN_RC_DUP));
            self.emit(Instruction::End);
            self.block_depth -= 1;

            self.emit(Instruction::LocalGet(d_addr));
            self.emit(Instruction::LocalGet(new_val));
            self.emit(Instruction::I32Load(mem_i32(8)));
            self.emit(Instruction::I32Store(mem_i32(16)));
            self.emit(Instruction::LocalGet(d_addr));
            self.emit(Instruction::LocalGet(new_val));
            self.emit(Instruction::I32Load(mem_i32(12)));
            self.emit(Instruction::I32Store(mem_i32(20)));
            self.emit(Instruction::LocalGet(d_addr));
            self.emit(Instruction::LocalGet(new_val));
            self.emit(Instruction::I64Load(mem_f64(16)));
            self.emit(Instruction::I64Store(mem_f64(24)));

            self.emit_drop_ptr(new_val);
          } else {
            self.emit(Instruction::LocalGet(d_addr));
            self.emit(Instruction::I32Const(ret_any_tag));
            self.emit(Instruction::I32Store(mem_i32(16)));
            self.emit(Instruction::LocalGet(d_addr));
            self.emit(Instruction::I32Const(i32::from(ret_is_heap)));
            self.emit(Instruction::I32Store(mem_i32(20)));
            self.emit(Instruction::LocalGet(d_addr));
            self.emit(Instruction::LocalGet(new_val));
            self.emit_store_slot(24, ret_vt);
          }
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

      self.emit_drop_ptr(src);
      self.emit(Instruction::LocalGet(dst));
      return Ok(());
    }

    if let Some(elem_ty) = extract_list_elem_type(coll_eff.as_ref()) {
      let in_ty = fn_sig
        .arg_types
        .first()
        .map(|p| merge_type_evidence(&elem_ty, p))
        .unwrap_or(elem_ty);
      let in_vt = wasm_val_type(in_ty.as_ref());
      let in_heap = classify_ownership(in_ty.as_ref()).is_heap_managed() && in_vt == ValType::I32;

      let out_elem_ty = extract_list_elem_type(expr_ty)
        .map(|et| merge_type_evidence(&et, &fn_sig.return_type))
        .unwrap_or_else(|| fn_sig.return_type.clone());
      let out_vt = wasm_val_type(out_elem_ty.as_ref());
      let out_heap = classify_ownership(out_elem_ty.as_ref()).is_heap_managed() && out_vt == ValType::I32;
      let desc_id = if out_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };

      self.emit_expr(coll_expr)?;
      let xs_tmp = self.alloc_set(ValType::I32);

      let native_idx = self.try_emit_native_int_index(key_expr)?;
      let idx_f64 = if native_idx.is_none() {
        self.emit_expr(key_expr)?;
        Some(self.alloc_set(ValType::F64))
      } else {
        None
      };

      let inline_fn = self.extract_inlineable_update_lambda(fn_expr, &[in_vt], out_vt);
      let fn_tmp = if inline_fn.is_none() {
        self.emit_expr(fn_expr)?;
        Some(self.alloc_set(ValType::I32))
      } else {
        None
      };
      let sig_idx = if fn_tmp.is_some() {
        Some(self.intern_sig(vec![ValType::I32, in_vt], vec![out_vt]))
      } else {
        None
      };

      let len_tmp = self.emit_load_collection_len(xs_tmp);

      // `update` skips out-of-bounds / non-integer indices without calling `f` and returns `xs` unchanged.
      if let Some(idx_i64) = native_idx {
        self.emit(Instruction::LocalGet(idx_i64));
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I64ExtendI32U);
        self.emit(Instruction::I64LtU);
      } else {
        let idx_f64 = idx_f64.expect("f64 index local");
        let len_f64 = self.alloc_local(ValType::F64);
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::F64ConvertI32U);
        self.emit(Instruction::LocalSet(len_f64));

        self.emit(Instruction::LocalGet(idx_f64));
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
      }
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        let idx_tmp = self.alloc_local(ValType::I32);
        if let Some(idx_i64) = native_idx {
          self.emit(Instruction::LocalGet(idx_i64));
          self.emit(Instruction::I32WrapI64);
        } else {
          self.emit(Instruction::LocalGet(idx_f64.expect("f64 index local")));
          self.emit(Instruction::I32TruncF64S);
        }
        self.emit(Instruction::LocalSet(idx_tmp));

        let emit_callback = |this: &mut Self, old_v: u32| -> Result<u32, PerceusCodegenError> {
          if let Some(func) = inline_fn {
            this.emit_inlined_update_lambda_call(func, &[(old_v, in_vt)])?;
          } else {
            let fn_tmp = fn_tmp.expect("closure local");
            this.emit(Instruction::LocalGet(fn_tmp));
            this.emit(Instruction::LocalGet(old_v));
            this.emit(Instruction::LocalGet(fn_tmp));
            this.emit(Instruction::I32Load(mem_i32(8)));
            this.emit(Instruction::CallIndirect {
              type_index: sig_idx.expect("sig_idx"),
              table_index: 0,
            });
          }
          Ok(this.alloc_set(out_vt))
        };

        let emit_cow_slow_path = |this: &mut Self| -> Result<(), PerceusCodegenError> {
          let old_v = this.alloc_local(in_vt);
          this.emit_slot_addr(xs_tmp, idx_tmp, 3);
          this.emit_load_slot(16, in_vt);
          this.emit(Instruction::LocalSet(old_v));
          if in_heap {
            this.emit_dup_ptr(old_v);
          }

          let new_v = emit_callback(this, old_v)?;

          let dst = this.emit_alloc_list_of_len(len_tmp, desc_id);
          this.emit(Instruction::LocalGet(dst));
          this.emit(Instruction::I32Const(16));
          this.emit(Instruction::I32Add);
          this.emit(Instruction::LocalGet(xs_tmp));
          this.emit(Instruction::I32Const(16));
          this.emit(Instruction::I32Add);
          this.emit(Instruction::LocalGet(len_tmp));
          this.emit(Instruction::I32Const(3));
          this.emit(Instruction::I32Shl);
          this.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

          if out_heap {
            let i_tmp = this.alloc_local(ValType::I32);
            this.emit(Instruction::I32Const(0));
            this.emit(Instruction::LocalSet(i_tmp));
            this.emit(Instruction::Block(BlockType::Empty));
            this.emit(Instruction::Loop(BlockType::Empty));
            this.block_depth += 2;
            {
              this.emit(Instruction::LocalGet(i_tmp));
              this.emit(Instruction::LocalGet(len_tmp));
              this.emit(Instruction::I32GeU);
              this.emit(Instruction::BrIf(1));

              this.emit(Instruction::LocalGet(i_tmp));
              this.emit(Instruction::LocalGet(idx_tmp));
              this.emit(Instruction::I32Ne);
              this.emit(Instruction::If(BlockType::Empty));
              this.block_depth += 1;
              this.emit_slot_addr(xs_tmp, i_tmp, 3);
              this.emit(Instruction::I32Load(mem_i32(16)));
              this.emit(Instruction::Call(FN_RC_DUP));
              this.emit(Instruction::End);
              this.block_depth -= 1;

              this.emit(Instruction::LocalGet(i_tmp));
              this.emit(Instruction::I32Const(1));
              this.emit(Instruction::I32Add);
              this.emit(Instruction::LocalSet(i_tmp));
              this.emit(Instruction::Br(0));
            }
            this.emit(Instruction::End);
            this.emit(Instruction::End);
            this.block_depth -= 2;
          }

          this.emit_slot_addr(dst, idx_tmp, 3);
          this.emit(Instruction::LocalGet(new_v));
          this.emit_store_slot(16, out_vt);

          this.emit_drop_ptr(xs_tmp);
          this.emit(Instruction::LocalGet(dst));
          Ok(())
        };

        if in_heap == out_heap {
          // Unique fast path (`xs.rc == 1`): slot take-and-put without dup or reallocation.
          self.emit(Instruction::LocalGet(xs_tmp));
          self.emit(Instruction::I32Load(mem_i32(0)));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::If(BlockType::Result(ValType::I32)));
          self.block_depth += 1;
          {
            let old_v = self.alloc_local(in_vt);
            self.emit_slot_addr(xs_tmp, idx_tmp, 3);
            self.emit_load_slot(16, in_vt);
            self.emit(Instruction::LocalSet(old_v));

            // Zero the heap slot before invoking the callback so the slot no longer holds
            // a reference and `old_v` can be mutated in place if its `rc == 1`.
            if in_heap {
              self.emit_slot_addr(xs_tmp, idx_tmp, 3);
              self.emit(Instruction::I32Const(0));
              self.emit(Instruction::I32Store(mem_i32(16)));
            }

            let new_v = emit_callback(self, old_v)?;

            self.emit_slot_addr(xs_tmp, idx_tmp, 3);
            self.emit(Instruction::LocalGet(new_v));
            self.emit_store_slot(16, out_vt);

            self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));

            self.emit(Instruction::LocalGet(xs_tmp));
          }
          self.emit(Instruction::Else);
          {
            emit_cow_slow_path(self)?;
          }
          self.emit(Instruction::End);
          self.block_depth -= 1;
        } else {
          emit_cow_slow_path(self)?;
        }
      }
      self.emit(Instruction::Else);
      {
        if let Some(fn_tmp) = fn_tmp {
          self.emit_drop_ptr(fn_tmp);
        }
        self.emit(Instruction::LocalGet(xs_tmp));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    if let Some((raw_k_ty, raw_v_ty)) = extract_map_kv_types(coll_eff.as_ref()) {
      let key_eff = self.effective_type(key_expr);
      let (out_k_ty, out_v_ty) = extract_map_kv_types(expr_ty).unwrap_or_else(|| (raw_k_ty.clone(), raw_v_ty.clone()));
      let k_ty = merge_type_evidence(&merge_type_evidence(&raw_k_ty, &out_k_ty), &key_eff);
      let v_ty_0 = merge_type_evidence(&raw_v_ty, &out_v_ty);
      let v_ty_1 = fn_sig.arg_types.first().map(|p| merge_type_evidence(&v_ty_0, p)).unwrap_or(v_ty_0);
      let v_ty = merge_type_evidence(&v_ty_1, &fn_sig.return_type);
      let k_vt = wasm_val_type(k_ty.as_ref());
      let k_heap = classify_ownership(k_ty.as_ref()).is_heap_managed() && k_vt == ValType::I32;
      let v_vt = wasm_val_type(v_ty.as_ref());
      let v_heap = classify_ownership(v_ty.as_ref()).is_heap_managed() && v_vt == ValType::I32;

      self.emit_expr(coll_expr)?;
      let map_tmp = self.alloc_set(ValType::I32);
      self.emit_expr(key_expr)?;
      let k_tmp = self.alloc_set(k_vt);
      self.emit_expr(fn_expr)?;
      let fn_tmp = self.alloc_set(ValType::I32);

      let idx = self.alloc_local(ValType::I32);
      self.emit_map_find_index_with_depth(map_tmp, k_tmp, k_ty.as_ref(), 0)?;
      self.emit(Instruction::LocalTee(idx));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32LtS);
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        self.emit_drop_ptr(fn_tmp);
        if k_heap {
          self.emit_drop_ptr(k_tmp);
        }
        self.emit(Instruction::LocalGet(map_tmp));
      }
      self.emit(Instruction::Else);
      {
        let old_v = self.alloc_local(v_vt);
        self.emit(Instruction::LocalGet(map_tmp));
        self.emit(Instruction::LocalGet(idx));
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit_load_slot(24, v_vt);
        self.emit(Instruction::LocalSet(old_v));
        if v_heap {
          self.emit_dup_ptr(old_v);
        }

        let sig_idx = self.intern_sig(vec![ValType::I32, v_vt], vec![v_vt]);
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::LocalGet(old_v));
        self.emit(Instruction::LocalGet(fn_tmp));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
        let new_v = self.alloc_set(v_vt);

        let next_map = self.emit_map_put_kv(map_tmp, k_tmp, new_v, k_ty.as_ref(), v_ty.as_ref(), true)?;
        self.emit(Instruction::LocalGet(next_map));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return Ok(());
    }

    if let Ok(s_layout) = self.resolve_struct_layout(None, coll_eff.as_ref(), None) {
      let s_layout = s_layout.clone();
      let key_eff = self.effective_type(key_expr);
      let key_vt = wasm_val_type(key_eff.as_ref());
      let key_is_heap = effective_ownership(key_expr.ownership, key_eff.as_ref()).is_heap_managed() && key_vt == ValType::I32;

      self.emit_expr(coll_expr)?;
      let src_tmp = self.alloc_set(ValType::I32);
      self.emit_expr(key_expr)?;
      let k_tmp = self.alloc_set(key_vt);
      self.emit_expr(fn_expr)?;
      let fn_tmp = self.alloc_set(ValType::I32);

      let out_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(src_tmp));
      self.emit(Instruction::LocalSet(out_tmp));

      let static_key_tag: Option<EdnTag> = match &key_expr.kind {
        PerceusExprKind::Literal(TypedLiteral::Tag(tag)) => Some(tag.clone()),
        PerceusExprKind::Literal(TypedLiteral::Str(s)) => Some(EdnTag::new(s.as_ref())),
        _ => None,
      };
      let fn_arg_vt = fn_sig.arg_types.first().map(|t| wasm_val_type(t.as_ref()));
      let fn_ret_is_never = matches!(fn_sig.return_type.as_ref(), CalcitTypeAnnotation::Never);
      let fn_ret_vt = wasm_val_type(fn_sig.return_type.as_ref());

      let emit_update_field = |this: &mut Self, f_idx: usize| {
        let target_fld = &s_layout.fields[f_idx];
        let old_v = this.alloc_local(target_fld.val_type);
        this.emit(Instruction::LocalGet(src_tmp));
        this.emit_load_slot(s_layout.field_offset(f_idx), target_fld.val_type);
        this.emit(Instruction::LocalSet(old_v));
        if target_fld.ownership.is_heap_managed() {
          this.emit_dup_ptr(old_v);
        }

        let sig_idx = this.intern_sig(vec![ValType::I32, target_fld.val_type], vec![fn_ret_vt]);
        this.emit(Instruction::LocalGet(fn_tmp));
        this.emit(Instruction::LocalGet(old_v));
        this.emit(Instruction::LocalGet(fn_tmp));
        this.emit(Instruction::I32Load(mem_i32(8)));
        this.emit(Instruction::CallIndirect {
          type_index: sig_idx,
          table_index: 0,
        });
        if fn_ret_is_never {
          this.emit(Instruction::Drop);
          this.emit(Instruction::Unreachable);
          return;
        }
        let new_v = this.alloc_set(fn_ret_vt);

        let dst_ptr = emit_alloc_const_header(this, s_layout.total_bytes, s_layout.kind_and_size);
        for (i, fld) in s_layout.fields.iter().enumerate() {
          let offset = s_layout.field_offset(i);
          if i == f_idx {
            this.emit(Instruction::LocalGet(dst_ptr));
            this.emit(Instruction::LocalGet(new_v));
            this.emit_store_slot(offset, fld.val_type);
          } else {
            this.emit(Instruction::LocalGet(dst_ptr));
            this.emit(Instruction::LocalGet(src_tmp));
            this.emit_load_slot(offset, fld.val_type);
            if fld.ownership.is_heap_managed() {
              let copy_tmp = this.alloc_local(ValType::I32);
              this.emit(Instruction::LocalTee(copy_tmp));
              this.emit(Instruction::Call(FN_RC_DUP));
              this.emit(Instruction::LocalGet(copy_tmp));
            }
            this.emit_store_slot(offset, fld.val_type);
          }
        }
        this.emit_drop_ptr(src_tmp);
        this.emit(Instruction::LocalGet(dst_ptr));
        this.emit(Instruction::LocalSet(out_tmp));
      };

      if let Some(tag) = static_key_tag {
        if let Some(f_idx) = s_layout.resolve_field_index(&tag, None) {
          let target_fld = &s_layout.fields[f_idx];
          if fn_arg_vt.is_none_or(|vt| vt == target_fld.val_type) && (fn_ret_is_never || fn_ret_vt == target_fld.val_type) {
            emit_update_field(self, f_idx);
          } else {
            self.emit_drop_ptr(fn_tmp);
          }
        } else {
          self.emit_drop_ptr(fn_tmp);
        }
      } else if matches!(key_eff.as_ref(), CalcitTypeAnnotation::Tag | CalcitTypeAnnotation::String) {
        self.emit(Instruction::Block(BlockType::Empty));
        self.block_depth += 1;
        for (f_idx, field) in s_layout.fields.iter().enumerate() {
          if matches!(key_eff.as_ref(), CalcitTypeAnnotation::Tag) {
            self.emit(Instruction::LocalGet(k_tmp));
            self.emit(Instruction::I32Const(s_layout.field_tag_ids[f_idx]));
            self.emit(Instruction::I32Eq);
          } else {
            let (f_addr, f_len) = self.registry.lookup_string(field.tag.ref_str().as_bytes());
            self.emit(Instruction::I32Const(f_addr));
            self.emit(Instruction::I32Const(f_len));
            self.emit(Instruction::Call(FN_STR_FROM_RODATA));
            let f_str = self.alloc_local(ValType::I32);
            self.emit(Instruction::LocalTee(f_str));
            self.emit(Instruction::LocalGet(k_tmp));
            self.emit(Instruction::Call(FN_STR_EQ_BORROW));
            let eq_tmp = self.alloc_set(ValType::I32);
            self.emit_drop_ptr(f_str);
            self.emit(Instruction::LocalGet(eq_tmp));
          }
          self.emit(Instruction::If(BlockType::Empty));
          self.block_depth += 1;
          if fn_arg_vt.is_none_or(|vt| vt == field.val_type) && (fn_ret_is_never || fn_ret_vt == field.val_type) {
            emit_update_field(self, f_idx);
          } else {
            self.emit_drop_ptr(fn_tmp);
          }
          self.emit(Instruction::Br(1));
          self.emit(Instruction::End);
          self.block_depth -= 1;
        }
        self.emit_drop_ptr(fn_tmp);
        self.emit(Instruction::End);
        self.block_depth -= 1;
      } else {
        self.emit_drop_ptr(fn_tmp);
      }

      if key_is_heap {
        self.emit_drop_ptr(k_tmp);
      }
      self.emit(Instruction::LocalGet(out_tmp));
      return Ok(());
    }

    Err(PerceusCodegenError::new(
      self.owner,
      format!("unsupported `update` receiver type `{coll_eff:?}` in Perceus RC WASM backend"),
    ))
  }

  pub(in crate::perceus_codegen) fn emit_decode_map_as(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    val_expr: &PerceusExpr,
    shape_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let val_eff = self.effective_type(val_expr);
    let shape_eff = self.effective_type(shape_expr);
    let shape_vt = wasm_val_type(shape_eff.as_ref());
    let shape_heap = effective_ownership(shape_expr.ownership, shape_eff.as_ref()).is_heap_managed() && shape_vt == ValType::I32;

    let out_vt = wasm_val_type(expr_ty);
    let out_heap = classify_ownership(expr_ty).is_heap_managed() && out_vt == ValType::I32;

    if matches!(val_eff.as_ref(), CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic)
      && !matches!(expr_ty, CalcitTypeAnnotation::Any | CalcitTypeAnnotation::Dynamic)
    {
      self.emit_expr(val_expr)?;
      let bx = self.alloc_set(ValType::I32);

      self.emit_expr(shape_expr)?;
      if shape_heap {
        self.emit(Instruction::Call(FN_RC_DROP));
      } else {
        self.emit(Instruction::Drop);
      }

      if let Some(expected_tag) = self.registry.lookup_any_type_id(expr_ty, "")
        && expected_tag != 0
      {
        self.emit(Instruction::LocalGet(bx));
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::I32Const(expected_tag));
        self.emit(Instruction::I32Ne);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        self.emit(Instruction::Unreachable);
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }

      let out = self.alloc_local(out_vt);
      self.emit(Instruction::LocalGet(bx));
      self.emit_load_slot(16, out_vt);
      self.emit(Instruction::LocalSet(out));
      if out_heap {
        self.emit_dup_ptr(out);
      }
      self.emit_drop_ptr(bx);
      self.emit(Instruction::LocalGet(out));
      return Ok(());
    }

    self.emit_expr(val_expr)?;
    let out = self.alloc_set(out_vt);
    self.emit_expr(shape_expr)?;
    if shape_heap {
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      self.emit(Instruction::Drop);
    }
    self.emit(Instruction::LocalGet(out));
    Ok(())
  }

  pub(in crate::perceus_codegen) fn emit_edn_value_for_type(
    &mut self,
    edn_val: &Edn,
    target_ty: &CalcitTypeAnnotation,
  ) -> Result<(), PerceusCodegenError> {
    if let Some(expanded) = unwrap_schema_alias(target_ty) {
      return self.emit_edn_value_for_type(edn_val, expanded.as_ref());
    }

    match (edn_val, target_ty) {
      (Edn::Number(n), CalcitTypeAnnotation::Number | CalcitTypeAnnotation::Numeric(_)) => {
        self.emit(Instruction::F64Const(Ieee64::from(*n)));
        Ok(())
      }
      (Edn::Bool(b), CalcitTypeAnnotation::Bool) => {
        self.emit(Instruction::I32Const(i32::from(*b)));
        Ok(())
      }
      (Edn::Nil, CalcitTypeAnnotation::Nil | CalcitTypeAnnotation::Unit) => {
        self.emit(Instruction::I32Const(0));
        Ok(())
      }
      (Edn::Tag(t), CalcitTypeAnnotation::Tag) => {
        let tid = self.registry.tag_ids.get(t.ref_str()).copied().unwrap_or(0);
        self.emit(Instruction::I32Const(tid));
        Ok(())
      }
      (Edn::Str(s), CalcitTypeAnnotation::String) => {
        let (addr, len) = self.registry.lookup_string(s.as_bytes());
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        Ok(())
      }
      (Edn::Struct(rec), _) => {
        let s_layout = self.resolve_struct_layout(None, target_ty, None)?.clone();
        let expected_short = s_layout.base_key.rsplit('/').next().unwrap_or(s_layout.base_key.as_str());
        if rec.name.as_ref().trim_start_matches(':') != expected_short {
          return Err(PerceusCodegenError::new(
            self.owner,
            format!("EDN struct name `{}` does not match `{expected_short}`", rec.name),
          ));
        }
        let mut field_locals = Vec::with_capacity(s_layout.fields.len());
        for f in &s_layout.fields {
          let fv = rec
            .pairs
            .iter()
            .find(|(k, _)| k == &f.tag)
            .map(|(_, v)| v)
            .ok_or_else(|| PerceusCodegenError::new(self.owner, format!("EDN struct missing field `{}`", f.tag)))?;
          self.emit_edn_value_for_type(fv, f.ty.as_ref())?;
          let tmp = self.alloc_set(f.val_type);
          field_locals.push((tmp, f.val_type));
        }
        let ptr = emit_alloc_const_header(self, s_layout.total_bytes, s_layout.kind_and_size);
        for (fi, (tmp, vt)) in field_locals.into_iter().enumerate() {
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::LocalGet(tmp));
          self.emit_store_slot(s_layout.field_offset(fi), vt);
        }
        self.emit(Instruction::LocalGet(ptr));
        Ok(())
      }
      (Edn::List(xs), _) if extract_list_elem_type(target_ty).is_some() => {
        let elem_ty = extract_list_elem_type(target_ty).unwrap();
        let vt = wasm_val_type(elem_ty.as_ref());
        let is_heap = classify_ownership(elem_ty.as_ref()).is_heap_managed() && vt == ValType::I32;
        let desc = if is_heap { DESC_LIST_HEAP } else { DESC_LIST_SCALAR };
        let mut locals = Vec::with_capacity(xs.0.len());
        for item in &xs.0 {
          self.emit_edn_value_for_type(item, elem_ty.as_ref())?;
          let tmp = self.alloc_set(vt);
          locals.push(tmp);
        }
        let len_l = self.alloc_local(ValType::I32);
        self.emit(Instruction::I32Const(locals.len() as i32));
        self.emit(Instruction::LocalSet(len_l));
        let ptr = self.emit_alloc_list_of_len(len_l, desc);
        for (i, tmp) in locals.into_iter().enumerate() {
          self.emit(Instruction::LocalGet(ptr));
          self.emit(Instruction::LocalGet(tmp));
          self.emit_store_slot(16 + (i as u64) * 8, vt);
        }
        self.emit(Instruction::LocalGet(ptr));
        Ok(())
      }
      _ => Err(PerceusCodegenError::new(
        self.owner,
        format!("EDN value `{edn_val:?}` does not match target type `{target_ty:?}`"),
      )),
    }
  }

  pub(in crate::perceus_codegen) fn emit_try_parse_cirru_edn_as(
    &mut self,
    expr_ty: &CalcitTypeAnnotation,
    text_expr: &PerceusExpr,
    shape_expr: &PerceusExpr,
  ) -> Result<(), PerceusCodegenError> {
    let res_layout = self.resolve_enum_layout(None, expr_ty, None)?.clone();
    let ok_idx = res_layout
      .resolve_variant_index(&EdnTag::new("ok"), Some(0))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Result layout missing `:ok`"))?;
    let err_idx = res_layout
      .resolve_variant_index(&EdnTag::new("err"), Some(1))
      .ok_or_else(|| PerceusCodegenError::new(self.owner, "Result layout missing `:err`"))?;
    let ok_ty = extract_applied_type_args(expr_ty)
      .into_iter()
      .next()
      .or_else(|| res_layout.variants[ok_idx].payload_types.first().cloned())
      .unwrap_or_else(|| Arc::new(CalcitTypeAnnotation::Any));
    let ok_vt = wasm_val_type(ok_ty.as_ref());

    let PerceusExprKind::Literal(TypedLiteral::Str(edn_text)) = &text_expr.kind else {
      return Err(PerceusCodegenError::new(
        self.owner,
        "`try-parse-cirru-edn-as` in Perceus WASM currently requires a static string literal input",
      ));
    };

    // Evaluate and drop `shape_expr` (e.g. `TypeValue(StructDef)`) to preserve any side effects/ownership.
    let shape_eff = self.effective_type(shape_expr);
    let shape_vt = wasm_val_type(shape_eff.as_ref());
    let shape_heap = effective_ownership(shape_expr.ownership, shape_eff.as_ref()).is_heap_managed() && shape_vt == ValType::I32;
    self.emit_expr(shape_expr)?;
    if shape_heap {
      self.emit(Instruction::Call(FN_RC_DROP));
    } else {
      self.emit(Instruction::Drop);
    }

    match cirru_edn::parse(edn_text) {
      Ok(parsed) => {
        self.emit_edn_value_for_type(&parsed, ok_ty.as_ref())?;
        let val_tmp = self.alloc_set(ok_vt);

        let ptr = emit_alloc_const_header(self, res_layout.total_bytes, res_layout.kind_and_size);
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::I32Const(ok_idx as i32));
        self.emit(Instruction::I32Store(mem_i32(8)));
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::LocalGet(val_tmp));
        self.emit_store_slot(EnumLayout::payload_offset(0), ok_vt);
        self.emit(Instruction::LocalGet(ptr));
        Ok(())
      }
      Err(err) => {
        let msg = err.to_string();
        let (addr, len) = self.registry.lookup_string(msg.as_bytes());
        self.emit(Instruction::I32Const(addr));
        self.emit(Instruction::I32Const(len));
        self.emit(Instruction::Call(FN_STR_FROM_RODATA));
        let err_tmp = self.alloc_set(ValType::I32);

        let ptr = emit_alloc_const_header(self, res_layout.total_bytes, res_layout.kind_and_size);
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::I32Const(err_idx as i32));
        self.emit(Instruction::I32Store(mem_i32(8)));
        self.emit(Instruction::LocalGet(ptr));
        self.emit(Instruction::LocalGet(err_tmp));
        self.emit(Instruction::I32Store(mem_i32(EnumLayout::payload_offset(0))));
        self.emit(Instruction::LocalGet(ptr));
        Ok(())
      }
    }
  }
}
