//! Core `Map` lowering helpers for [`FnCodegen`].

use super::*;

impl<'a> FnCodegen<'a> {
  pub(in crate::perceus_codegen) fn emit_map_find_index_with_depth(
    &mut self,
    map_local: u32,
    key_local: u32,
    key_ty: &CalcitTypeAnnotation,
    depth: usize,
  ) -> Result<(), PerceusCodegenError> {
    self.emit_find_index_with_stride(map_local, key_local, key_ty, 4, depth)
  }

  pub(in crate::perceus_codegen) fn emit_map_put_kv(
    &mut self,
    map_local: u32,
    key_local: u32,
    val_local: u32,
    key_ty: &CalcitTypeAnnotation,
    val_ty: &CalcitTypeAnnotation,
    count_reuse: bool,
  ) -> Result<u32, PerceusCodegenError> {
    self.emit_map_put_kv_opt_cached(map_local, key_local, val_local, key_ty, val_ty, count_reuse, None)
  }

  #[allow(clippy::too_many_arguments)]
  pub(in crate::perceus_codegen) fn emit_map_put_kv_opt_cached(
    &mut self,
    map_local: u32,
    key_local: u32,
    val_local: u32,
    key_ty: &CalcitTypeAnnotation,
    val_ty: &CalcitTypeAnnotation,
    count_reuse: bool,
    precomputed_idx: Option<u32>,
  ) -> Result<u32, PerceusCodegenError> {
    let key_val_ty = wasm_val_type(key_ty);
    let val_val_ty = wasm_val_type(val_ty);
    let desc_id = map_desc_id(
      classify_ownership(key_ty).is_heap_managed(),
      classify_ownership(val_ty).is_heap_managed(),
    );

    let idx_tmp = if let Some(cached_idx) = precomputed_idx {
      self.emit(Instruction::LocalGet(cached_idx));
      cached_idx
    } else {
      let tmp = self.alloc_local(ValType::I32);
      self.emit_map_find_index_with_depth(map_local, key_local, key_ty, 0)?;
      self.emit(Instruction::LocalTee(tmp));
      tmp
    };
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
      self.emit_slot_addr(dst_tmp, idx_tmp, 4);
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
      let old_len = self.emit_load_collection_len(map_local);

      let dst_tmp = self.alloc_local(ValType::I32);
      self.emit(Instruction::LocalGet(map_local));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::I32Const(i32::from(count_reuse)));
      self.emit(Instruction::Call(FN_MAP_PREPARE_INSERT));
      self.emit(Instruction::LocalSet(dst_tmp));

      let slot_base = self.alloc_local(ValType::I32);
      self.emit_slot_addr(dst_tmp, old_len, 4);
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
    let cap = entries.len() as i32;
    let total_bytes = collection_hashed_total_bytes(cap, 4);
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

    if cap > HASH_INDEX_THRESHOLD {
      self.emit(Instruction::LocalGet(ptr));
      self.emit(Instruction::I32Const(cap));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::Call(FN_HASHED_COLL_INIT_TRAILER));
    }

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
    let single_cached_idx = if kv_args.len() == 2 && !classify_ownership(k_acc.as_ref()).is_heap_managed() {
      if let (Some((_, m_idx)), Some((_, k_idx))) = (self.peel_local_wasm_idx(map_expr), self.peel_local_wasm_idx(&kv_args[0])) {
        self.lookup_cached_map_index(m_idx, k_idx)
      } else {
        None
      }
    } else {
      None
    };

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

    for (idx, (k_tmp, v_tmp)) in evaluated.into_iter().enumerate() {
      let cached = if idx == 0 { single_cached_idx } else { None };
      map_tmp = self.emit_map_put_kv_opt_cached(map_tmp, k_tmp, v_tmp, k_acc.as_ref(), v_acc.as_ref(), true, cached)?;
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
    let can_hash_fast = self.can_hash_index_map_key(k_acc.as_ref(), 0);

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalSet(map_tmp));

    let mut k_tmps = Vec::with_capacity(key_exprs.len());
    for k_expr in key_exprs {
      self.emit_expr_coerced(k_expr, k_acc.as_ref())?;
      let tmp = self.alloc_local(k_val_ty);
      self.emit(Instruction::LocalSet(tmp));
      k_tmps.push(tmp);
    }

    for k_tmp in k_tmps {
      let idx_tmp = self.alloc_local(ValType::I32);
      self.emit_map_find_index_with_depth(map_tmp, k_tmp, k_acc.as_ref(), 0)?;
      self.emit(Instruction::LocalSet(idx_tmp));
      if k_is_heap {
        self.emit_rc_drop(k_tmp);
      }
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32GeS);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        if can_hash_fast {
          self.emit_map_dissoc_at_hashed(map_tmp, idx_tmp, k_acc.as_ref(), k_val_ty, k_is_heap, v_is_heap, desc_id)?;
        } else {
          self.emit(Instruction::LocalGet(map_tmp));
          self.emit(Instruction::LocalGet(idx_tmp));
          self.emit(Instruction::I32Const(desc_id));
          self.emit(Instruction::Call(FN_MAP_REMOVE_AT));
          self.emit(Instruction::LocalSet(map_tmp));
        }
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }

    self.emit(Instruction::LocalGet(map_tmp));
    Ok(())
  }

  /// Mirrors `can_hash_index_type` in `collections/helpers.rs` for `Map` key types.
  fn can_hash_index_map_key(&self, ty: &CalcitTypeAnnotation, depth: usize) -> bool {
    if depth > 8 {
      return false;
    }
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.can_hash_index_map_key(expanded.as_ref(), depth + 1);
    }
    if crate::perceus_codecs::is_nominal_named(ty, "JsonValue") || crate::perceus_codecs::is_nominal_named(ty, "EdnValue") {
      return false;
    }
    match ty {
      CalcitTypeAnnotation::Number
      | CalcitTypeAnnotation::Numeric(_)
      | CalcitTypeAnnotation::Bool
      | CalcitTypeAnnotation::Tag
      | CalcitTypeAnnotation::Nil
      | CalcitTypeAnnotation::Unit
      | CalcitTypeAnnotation::String
      | CalcitTypeAnnotation::Symbol
      | CalcitTypeAnnotation::Buffer
      | CalcitTypeAnnotation::CirruQuote => true,
      CalcitTypeAnnotation::List(inner) | CalcitTypeAnnotation::Set(inner) | CalcitTypeAnnotation::Nullable(inner) => {
        self.can_hash_index_map_key(inner.as_ref(), depth + 1)
      }
      CalcitTypeAnnotation::Tuple(items) => items.iter().all(|t| self.can_hash_index_map_key(t.as_ref(), depth + 1)),
      CalcitTypeAnnotation::Map(k, v) => {
        self.can_hash_index_map_key(k.as_ref(), depth + 1) && self.can_hash_index_map_key(v.as_ref(), depth + 1)
      }
      CalcitTypeAnnotation::StructDef(s) => {
        s.generics.is_empty() && s.field_types.iter().all(|t| self.can_hash_index_map_key(t.as_ref(), depth + 1))
      }
      CalcitTypeAnnotation::EnumDef(e) => {
        e.generics().is_empty()
          && e
            .variants()
            .iter()
            .all(|v| v.payload_types().iter().all(|t| self.can_hash_index_map_key(t.as_ref(), depth + 1)))
      }
      CalcitTypeAnnotation::TypeRef(_, _) => {
        if let Some(s_layout) = self.registry.lookup_struct_spec(None, ty, None) {
          !self.component.is_resource_desc(s_layout.desc_id)
            && s_layout
              .fields
              .iter()
              .all(|f| self.can_hash_index_map_key(f.ty.as_ref(), depth + 1))
        } else if let Some(e_layout) = self.registry.lookup_enum_spec(None, ty, None) {
          e_layout
            .variants
            .iter()
            .all(|v| v.payload_types.iter().all(|t| self.can_hash_index_map_key(t.as_ref(), depth + 1)))
        } else {
          false
        }
      }
      _ => false,
    }
  }

  /// O(1) in-place `Map` removal when `rc == 1` and the open-addressed hash trailer is active:
  /// swap-removes the last entry into `idx_tmp` and performs backward-shift deletion in the
  /// hash table, preserving `trailer[0] == new_len` so subsequent lookups avoid an O(N) rebuild.
  #[allow(clippy::too_many_arguments)]
  fn emit_map_dissoc_at_hashed(
    &mut self,
    map_tmp: u32,
    idx_tmp: u32,
    k_acc: &CalcitTypeAnnotation,
    k_val_ty: ValType,
    k_is_heap: bool,
    v_is_heap: bool,
    desc_id: i32,
  ) -> Result<(), PerceusCodegenError> {
    let saved_depth = self.block_depth;
    let old_len_tmp = self.alloc_local(ValType::I32);
    let new_len_tmp = self.alloc_local(ValType::I32);
    let trailer_tmp = self.alloc_local(ValType::I32);

    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalTee(old_len_tmp));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Sub);
    self.emit(Instruction::LocalSet(new_len_tmp));

    // Fast path condition: rc == 1 && new_len > HASH_INDEX_THRESHOLD && trailer != 0 && trailer[0] == old_len
    self.emit(Instruction::LocalGet(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(0)));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Eq);
    self.emit(Instruction::LocalGet(new_len_tmp));
    self.emit(Instruction::I32Const(HASH_INDEX_THRESHOLD));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::I32And);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::I32Const(4));
      self.emit(Instruction::Call(FN_HASHED_COLL_TRAILER));
      self.emit(Instruction::LocalTee(trailer_tmp));
      self.emit(Instruction::If(BlockType::Result(ValType::I32)));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(trailer_tmp));
        self.emit(Instruction::I32Load(mem_i32(0)));
        self.emit(Instruction::LocalGet(old_len_tmp));
        self.emit(Instruction::I32Eq);
      }
      self.emit(Instruction::Else);
      {
        self.emit(Instruction::I32Const(0));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::I32Const(0));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    {
      let mask_tmp = self.alloc_local(ValType::I32);
      let del_entry_addr = self.alloc_local(ValType::I32);
      let del_key = self.alloc_local(k_val_ty);
      let target_slot = self.alloc_local(ValType::I32);
      let hole_tmp = self.alloc_local(ValType::I32);

      // mask = trailer[4] ^ HASH_INDEX_COOKIE_XOR
      self.emit(Instruction::LocalGet(trailer_tmp));
      self.emit(Instruction::I32Load(mem_i32(4)));
      self.emit(Instruction::I32Const(HASH_INDEX_COOKIE_XOR));
      self.emit(Instruction::I32Xor);
      self.emit(Instruction::LocalSet(mask_tmp));

      // del_entry_addr = map_tmp + (idx_tmp << 4); del_key = entry[idx_tmp].key
      self.emit_slot_addr(map_tmp, idx_tmp, 4);
      self.emit(Instruction::LocalTee(del_entry_addr));
      self.emit_load_slot(16, k_val_ty);
      self.emit(Instruction::LocalSet(del_key));

      // target_slot = idx_tmp + 1
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(target_slot));

      // a) Probe from hash(del_key) & mask until bucket[hole] == idx_tmp + 1.
      self.emit_borrowed_hash(k_acc, del_key, 0)?;
      self.emit(Instruction::LocalGet(mask_tmp));
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalSet(hole_tmp));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(trailer_tmp));
        self.emit(Instruction::LocalGet(hole_tmp));
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalGet(target_slot));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(hole_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(mask_tmp));
        self.emit(Instruction::I32And);
        self.emit(Instruction::LocalSet(hole_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      // b) Drop old heap key and old heap value at entry `idx_tmp`.
      if k_is_heap {
        self.emit_rc_drop(del_key);
      }
      if v_is_heap {
        self.emit(Instruction::LocalGet(del_entry_addr));
        self.emit(Instruction::I32Load(mem_i32(24)));
        self.emit(Instruction::Call(FN_RC_DROP));
      }

      // c) If idx_tmp < new_len, move entry `new_len` into `idx_tmp` and retarget its bucket.
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::LocalGet(new_len_tmp));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        let moved_key = self.alloc_local(k_val_ty);
        let mpos_tmp = self.alloc_local(ValType::I32);

        self.emit(Instruction::LocalGet(del_entry_addr));
        self.emit(Instruction::I32Const(16));
        self.emit(Instruction::I32Add);
        self.emit_slot_addr(map_tmp, new_len_tmp, 4);
        self.emit(Instruction::I32Const(16));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Const(16));
        self.emit(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

        self.emit(Instruction::LocalGet(del_entry_addr));
        self.emit_load_slot(16, k_val_ty);
        self.emit(Instruction::LocalSet(moved_key));

        self.emit_borrowed_hash(k_acc, moved_key, 0)?;
        self.emit(Instruction::LocalGet(mask_tmp));
        self.emit(Instruction::I32And);
        self.emit(Instruction::LocalSet(mpos_tmp));

        self.emit(Instruction::Block(BlockType::Empty));
        self.emit(Instruction::Loop(BlockType::Empty));
        self.block_depth += 2;
        {
          self.emit(Instruction::LocalGet(trailer_tmp));
          self.emit(Instruction::LocalGet(mpos_tmp));
          self.emit(Instruction::I32Const(2));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Load(mem_i32(8)));
          self.emit(Instruction::LocalGet(old_len_tmp));
          self.emit(Instruction::I32Eq);
          self.emit(Instruction::BrIf(1));

          self.emit(Instruction::LocalGet(mpos_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(mask_tmp));
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalSet(mpos_tmp));
          self.emit(Instruction::Br(0));
        }
        self.emit(Instruction::End);
        self.emit(Instruction::End);
        self.block_depth -= 2;

        self.emit(Instruction::LocalGet(trailer_tmp));
        self.emit(Instruction::LocalGet(mpos_tmp));
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(target_slot));
        self.emit(Instruction::I32Store(mem_i32(8)));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      // d) Open-addressing backward-shift deletion starting from `hole`.
      let cur_tmp = self.alloc_local(ValType::I32);
      let slot_val_tmp = self.alloc_local(ValType::I32);
      let ckey_tmp = self.alloc_local(k_val_ty);
      let nat_tmp = self.alloc_local(ValType::I32);

      self.emit(Instruction::LocalGet(hole_tmp));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalGet(mask_tmp));
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalSet(cur_tmp));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(trailer_tmp));
        self.emit(Instruction::LocalGet(cur_tmp));
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalTee(slot_val_tmp));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(slot_val_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::I32Const(4));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::LocalGet(map_tmp));
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, k_val_ty);
        self.emit(Instruction::LocalSet(ckey_tmp));

        self.emit_borrowed_hash(k_acc, ckey_tmp, 0)?;
        self.emit(Instruction::LocalGet(mask_tmp));
        self.emit(Instruction::I32And);
        self.emit(Instruction::LocalSet(nat_tmp));

        self.emit(Instruction::LocalGet(hole_tmp));
        self.emit(Instruction::LocalGet(nat_tmp));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalGet(mask_tmp));
        self.emit(Instruction::I32And);

        self.emit(Instruction::LocalGet(cur_tmp));
        self.emit(Instruction::LocalGet(nat_tmp));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalGet(mask_tmp));
        self.emit(Instruction::I32And);

        self.emit(Instruction::I32LtU);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(trailer_tmp));
          self.emit(Instruction::LocalGet(hole_tmp));
          self.emit(Instruction::I32Const(2));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(slot_val_tmp));
          self.emit(Instruction::I32Store(mem_i32(8)));

          self.emit(Instruction::LocalGet(cur_tmp));
          self.emit(Instruction::LocalSet(hole_tmp));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(cur_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(mask_tmp));
        self.emit(Instruction::I32And);
        self.emit(Instruction::LocalSet(cur_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(trailer_tmp));
      self.emit(Instruction::LocalGet(hole_tmp));
      self.emit(Instruction::I32Const(2));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Add);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::I32Store(mem_i32(8)));

      // e) Update map_tmp.len, trailer[0], and reuse counter.
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(new_len_tmp));
      self.emit(Instruction::I32Store(mem_i32(8)));

      self.emit(Instruction::LocalGet(trailer_tmp));
      self.emit(Instruction::LocalGet(new_len_tmp));
      self.emit(Instruction::I32Store(mem_i32(0)));

      self.emit(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      self.emit(Instruction::I32Const(1));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::GlobalSet(GLOBAL_REUSE_HITS));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit(Instruction::LocalGet(idx_tmp));
      self.emit(Instruction::I32Const(desc_id));
      self.emit(Instruction::Call(FN_MAP_REMOVE_AT));
      self.emit(Instruction::LocalSet(map_tmp));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    debug_assert_eq!(self.block_depth, saved_depth);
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

    self.emit_map_find_index_with_depth(map_tmp, k_tmp, merged_k.as_ref(), 0)?;
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);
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

    let idx_tmp = self.alloc_local(ValType::I32);
    self.emit_map_find_index_with_depth(map_tmp, k_tmp, merged_k.as_ref(), 0)?;
    self.emit(Instruction::LocalTee(idx_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      if k_is_heap {
        self.emit_rc_drop(k_tmp);
      }
      let val_tmp = self.alloc_local(val_val_ty);
      self.emit_slot_addr(map_tmp, idx_tmp, 4);
      self.emit_load_slot(24, val_val_ty);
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

    let idx_tmp = self.alloc_local(ValType::I32);
    self.emit_map_find_index_with_depth(map_tmp, k_tmp, &CalcitTypeAnnotation::Tag, 0)?;
    self.emit(Instruction::LocalTee(idx_tmp));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32GeS);

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let val_tmp = self.alloc_local(val_val_ty);
      self.emit_slot_addr(map_tmp, idx_tmp, 4);
      self.emit_load_slot(24, val_val_ty);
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

    let acc = tmps[0];
    for &rhs in &tmps[1..] {
      let rhs_len = self.emit_load_collection_len(rhs);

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

        self.emit_slot_addr(rhs, i_tmp, 4);
        self.emit(Instruction::LocalTee(entry_addr));
        self.emit_load_slot(16, k_val_ty);
        self.emit(Instruction::LocalSet(k_tmp));

        self.emit(Instruction::LocalGet(entry_addr));
        self.emit_load_slot(24, v_val_ty);
        self.emit(Instruction::LocalSet(v_tmp));

        if k_is_heap {
          self.emit_rc_dup(k_tmp);
        }
        if v_is_heap {
          self.emit_rc_dup(v_tmp);
        }

        let next_acc = self.emit_map_put_kv(acc, k_tmp, v_tmp, k_acc.as_ref(), v_acc.as_ref(), false)?;
        self.emit(Instruction::LocalGet(next_acc));
        self.emit(Instruction::LocalSet(acc));

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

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

    let len_tmp = self.emit_load_collection_len(map_tmp);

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

      self.emit_slot_addr(map_tmp, i_tmp, 4);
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

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(map_tmp);
    if val_is_heap {
      self.emit_rc_drop(needle);
    }
    self.emit(Instruction::LocalGet(found));
    Ok(())
  }

  fn emit_map_extract_slot(
    &mut self,
    map_expr: &PerceusExpr,
    slot_ty: &CalcitTypeAnnotation,
    src_offset: u64,
    heap_desc: i32,
    scalar_desc: i32,
  ) -> Result<(), PerceusCodegenError> {
    let slot_vt = wasm_val_type(slot_ty);
    let slot_is_heap = classify_ownership(slot_ty).is_heap_managed() && slot_vt == ValType::I32;
    let desc_id = if slot_is_heap { heap_desc } else { scalar_desc };

    self.emit_expr(map_expr)?;
    let map_tmp = self.alloc_local(ValType::I32);
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalTee(map_tmp));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));

    let out_ptr = self.emit_alloc_list_of_len(len_tmp, desc_id);
    let i_tmp = self.alloc_local(ValType::I32);
    let elem_tmp = self.alloc_local(slot_vt);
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

      self.emit_slot_addr(map_tmp, i_tmp, 4);
      self.emit_load_slot(src_offset, slot_vt);
      self.emit(Instruction::LocalSet(elem_tmp));
      if slot_is_heap {
        self.emit_rc_dup(elem_tmp);
      }

      self.emit_slot_addr(out_ptr, i_tmp, 3);
      self.emit(Instruction::LocalGet(elem_tmp));
      self.emit_store_slot(16, slot_vt);

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit_rc_drop(map_tmp);
    self.emit(Instruction::LocalGet(out_ptr));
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
    self.emit_map_extract_slot(map_expr, key_ty.as_ref(), 16, DESC_SET_HEAP, DESC_SET_SCALAR)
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
      self.emit_slot_addr(map_tmp, i_tmp, 4);
      self.emit(Instruction::LocalSet(entry));

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(16, k_val_ty);
      self.emit(Instruction::LocalSet(k_tmp));
      if k_is_heap {
        self.emit_rc_dup(k_tmp);
      }

      self.emit(Instruction::LocalGet(entry));
      self.emit_load_slot(24, v_val_ty);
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

      self.emit_slot_addr(out_ptr, i_tmp, 3);
      self.emit(Instruction::LocalGet(pair_ptr));
      self.emit(Instruction::I32Store(mem_i32(16)));

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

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
    self.emit_map_extract_slot(map_expr, val_ty.as_ref(), 24, DESC_LIST_HEAP, DESC_LIST_SCALAR)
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

      self.emit_slot_addr(a_tmp, i_tmp, 4);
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
          self.emit_rc_dup(k_tmp);
        }
        let next = self.emit_set_include_one(out_set, k_tmp, key_ty.as_ref())?;
        self.emit(Instruction::LocalGet(next));
        self.emit(Instruction::LocalSet(out_set));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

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
      self.emit_slot_addr(a_tmp, i_tmp, 4);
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
          self.emit_rc_dup(k_tmp);
        }
        if v_heap {
          self.emit_rc_dup(v_tmp);
        }
        let next = self.emit_map_put_kv(out_map, k_tmp, v_tmp, k_ty.as_ref(), v_ty.as_ref(), false)?;
        self.emit(Instruction::LocalGet(next));
        self.emit(Instruction::LocalSet(out_map));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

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
      self.emit_slot_addr(a_tmp, i_tmp, 4);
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

        self.emit_slot_addr(b_tmp, b_idx, 4);
        self.emit_load_slot(24, vb_vt);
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
        let next = self.emit_set_include_one(drop_keys, k_tmp, k_ty.as_ref())?;
        self.emit(Instruction::LocalGet(next));
        self.emit(Instruction::LocalSet(drop_keys));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit_inc_i32(i_tmp);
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
      self.emit_slot_addr(b_tmp, i_tmp, 4);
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
          self.emit_rc_dup(k_tmp);
        }
        if vb_heap {
          self.emit_rc_dup(vb_tmp);
        }
        let next = self.emit_map_put_kv(new_diff, k_tmp, vb_tmp, k_ty.as_ref(), vb_ty.as_ref(), false)?;
        self.emit(Instruction::LocalGet(next));
        self.emit(Instruction::LocalSet(new_diff));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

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
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit_load_slot(16, k_vt);
      self.emit(Instruction::LocalSet(k0));
      if k_heap {
        self.emit_rc_dup(k0);
      }
      self.emit(Instruction::LocalGet(map_tmp));
      self.emit_load_slot(24, v_vt);
      self.emit(Instruction::LocalSet(v0));
      if v_heap {
        self.emit_rc_dup(v0);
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
          self.emit_rc_dup(tk);
        }
        self.emit(Instruction::LocalGet(src_entry));
        self.emit_load_slot(24, v_vt);
        self.emit(Instruction::LocalSet(tv));
        if v_heap {
          self.emit_rc_dup(tv);
        }

        let dst_entry = self.alloc_local(ValType::I32);
        self.emit_slot_addr(tail_ptr, i_tmp, 4);
        self.emit(Instruction::LocalSet(dst_entry));

        self.emit(Instruction::LocalGet(dst_entry));
        self.emit(Instruction::LocalGet(tk));
        self.emit_store_slot(16, k_vt);
        self.emit(Instruction::LocalGet(dst_entry));
        self.emit(Instruction::LocalGet(tv));
        self.emit_store_slot(24, v_vt);

        self.emit_inc_i32(i_tmp);
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit_rc_drop(map_tmp);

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
