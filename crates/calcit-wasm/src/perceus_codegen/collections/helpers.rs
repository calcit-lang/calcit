//! Shared allocation, index validation, and comparison helpers for collection lowering.

use super::*;

impl<'a> FnCodegen<'a> {
  /// Emits `rc_dup(ptr_local)` (inlined when under per-function cap).
  pub(in crate::perceus_codegen) fn emit_rc_dup(&mut self, ptr_local: u32) {
    self.emit_dup_ptr(ptr_local);
  }

  /// Emits `rc_drop(ptr_local)`.
  pub(in crate::perceus_codegen) fn emit_rc_drop(&mut self, ptr_local: u32) {
    self.emit(Instruction::LocalGet(ptr_local));
    self.emit(Instruction::Call(FN_RC_DROP));
  }

  /// Emits `local = local + 1` for an `i32` loop counter.
  pub(super) fn emit_inc_i32(&mut self, local: u32) {
    self.emit(Instruction::LocalGet(local));
    self.emit(Instruction::I32Const(1));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::LocalSet(local));
  }

  /// Pushes `base_local + (idx_local << stride_shift)` onto the WASM stack.
  pub(in crate::perceus_codegen) fn emit_slot_addr(&mut self, base_local: u32, idx_local: u32, stride_shift: i32) {
    self.emit(Instruction::LocalGet(base_local));
    self.emit(Instruction::LocalGet(idx_local));
    self.emit(Instruction::I32Const(stride_shift));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Add);
  }

  /// Traps (`unreachable`) when the `i32` condition on top of the stack is non-zero.
  pub(super) fn emit_trap_if(&mut self) {
    self.emit(Instruction::If(BlockType::Empty));
    self.block_depth += 1;
    self.emit(Instruction::Unreachable);
    self.emit(Instruction::End);
    self.block_depth -= 1;
  }

  /// Allocates a local `i32` and loads the collection length word (`offset 8`) from `ptr_local`.
  pub(in crate::perceus_codegen) fn emit_load_collection_len(&mut self, ptr_local: u32) -> u32 {
    let len_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(ptr_local));
    self.emit(Instruction::I32Load(mem_i32(8)));
    self.emit(Instruction::LocalSet(len_tmp));
    len_tmp
  }

  /// Allocates a variable-size heap object of `total_bytes_local` bytes (must be 8-byte aligned),
  /// tees the pointer into a new local `dst`, and writes the
  /// `(size_tag << 16) | (desc_id & 0xFFFF)` header word at `dst + 4`.
  ///
  /// When under the per-function inline site cap, emits an inline segregated free-list pop
  /// for small blocks (`MIN_ALLOC_BYTES <= total_bytes_local < FREE_LIST_MAX_BYTES`),
  /// falling back to `call $alloc(total_bytes_local)` on an empty bucket or large size.
  pub(super) fn emit_alloc_with_header(&mut self, total_bytes_local: u32, desc_id: i32) -> u32 {
    const MAX_INLINE_DYNAMIC_ALLOC_SITES: u32 = 32;
    let dst = self.alloc_local(ValType::I32);

    if self.inline_drop_sites < MAX_INLINE_DYNAMIC_ALLOC_SITES {
      self.inline_drop_sites += 1;
      let head_addr = self.alloc_local(ValType::I32);
      self.emit(Instruction::I32Const(0));
      self.emit(Instruction::LocalSet(dst));

      // Fast path: MIN_ALLOC_BYTES <=u total_bytes_local <u FREE_LIST_MAX_BYTES (8-byte aligned).
      self.emit(Instruction::LocalGet(total_bytes_local));
      self.emit(Instruction::I32Const(MIN_ALLOC_BYTES));
      self.emit(Instruction::I32Sub);
      self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES - MIN_ALLOC_BYTES));
      self.emit(Instruction::I32LtU);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        // head_addr = FREE_LIST_TABLE_BASE + (total_bytes >> 1)
        // since bucket = total_bytes >> 3 and (bucket << 2) == (total_bytes >> 1) for 8-byte aligned sizes.
        self.emit(Instruction::I32Const(FREE_LIST_TABLE_BASE));
        self.emit(Instruction::LocalGet(total_bytes_local));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32ShrU);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalTee(head_addr));

        // dst = i32.load(head_addr)
        self.emit(Instruction::I32Load(mem_i32(0)));
        self.emit(Instruction::LocalTee(dst));
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          // Pop free-list head: i32.store(head_addr, i32.load(dst))
          self.emit(Instruction::LocalGet(head_addr));
          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::I32Load(mem_i32(0)));
          self.emit(Instruction::I32Store(mem_i32(0)));

          // Init rc = 1: i32.store(dst, 1)
          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Store(mem_i32(0)));

          // Init header word 1: i32.store(dst + 4, (total_bytes << 16) | (desc_id & 0xFFFF))
          self.emit(Instruction::LocalGet(dst));
          self.emit(Instruction::LocalGet(total_bytes_local));
          self.emit(Instruction::I32Const(16));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Const(desc_id & 0xFFFF));
          self.emit(Instruction::I32Or);
          self.emit(Instruction::I32Store(mem_i32(4)));

          // Increment $live_allocs and $total_allocs identically to `$alloc`.
          self.emit(Instruction::GlobalGet(GLOBAL_LIVE_ALLOCS));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::GlobalSet(GLOBAL_LIVE_ALLOCS));

          self.emit(Instruction::GlobalGet(GLOBAL_TOTAL_ALLOCS));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::GlobalSet(GLOBAL_TOTAL_ALLOCS));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      // Fallback on empty bucket or large block.
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::I32Eqz);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        self.emit(Instruction::LocalGet(total_bytes_local));
        self.emit(Instruction::Call(FN_ALLOC));
        self.emit(Instruction::LocalTee(dst));

        self.emit(Instruction::LocalGet(total_bytes_local));
        self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
        self.emit(Instruction::LocalGet(total_bytes_local));
        self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
        self.emit(Instruction::I32LtU);
        self.emit(Instruction::Select);
        self.emit(Instruction::I32Const(16));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Const(desc_id & 0xFFFF));
        self.emit(Instruction::I32Or);
        self.emit(Instruction::I32Store(mem_i32(4)));
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;
      return dst;
    }

    self.emit(Instruction::LocalGet(total_bytes_local));
    self.emit(Instruction::Call(FN_ALLOC));
    self.emit(Instruction::LocalTee(dst));

    self.emit(Instruction::LocalGet(total_bytes_local));
    self.emit(Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
    self.emit(Instruction::LocalGet(total_bytes_local));
    self.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES));
    self.emit(Instruction::I32LtU);
    self.emit(Instruction::Select);
    self.emit(Instruction::I32Const(16));
    self.emit(Instruction::I32Shl);
    self.emit(Instruction::I32Const(desc_id & 0xFFFF));
    self.emit(Instruction::I32Or);
    self.emit(Instruction::I32Store(mem_i32(4)));
    dst
  }

  pub(in crate::perceus_codegen) fn emit_alloc_bytes_of_len(&mut self, byte_len_local: u32, desc_id: i32) -> u32 {
    let aligned = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Const(19));
    self.emit(Instruction::I32Add);
    self.emit(Instruction::I32Const(-8));
    self.emit(Instruction::I32And);
    self.emit(Instruction::LocalSet(aligned));

    let dst = self.emit_alloc_with_header(aligned, desc_id);
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Store(mem_i32(8)));
    dst
  }

  pub(in crate::perceus_codegen) fn emit_alloc_str_of_len(&mut self, byte_len_local: u32) -> u32 {
    self.emit_alloc_bytes_of_len(byte_len_local, DESC_STRING)
  }

  pub(in crate::perceus_codegen) fn emit_alloc_uninit_string(&mut self, byte_len_local: u32) -> u32 {
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Const(i32::MAX - 20));
    self.emit(Instruction::I32GtU);
    self.emit_trap_if();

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
    self.emit(Instruction::LocalSet(total_bytes));

    let dst = self.emit_alloc_with_header(total_bytes, DESC_STRING);
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(byte_len_local));
    self.emit(Instruction::I32Store(mem_i32(8)));
    dst
  }

  fn emit_alloc_collection_of_len(&mut self, len_local: u32, stride_shift: i32, desc_id: i32) -> u32 {
    let has_hash_index = matches!(desc_id, DESC_SET_SCALAR | DESC_SET_HEAP | DESC_MAP_SS..=DESC_MAP_HH);
    let total_bytes = self.alloc_local(ValType::I32);
    if has_hash_index {
      self.emit(Instruction::LocalGet(len_local));
      self.emit(Instruction::I32Const(stride_shift));
      self.emit(Instruction::Call(FN_HASHED_COLL_BYTES));
      self.emit(Instruction::LocalSet(total_bytes));
    } else {
      self.emit(Instruction::LocalGet(len_local));
      self.emit(Instruction::I32Const((i32::MAX - 16) >> stride_shift));
      self.emit(Instruction::I32GtU);
      self.emit_trap_if();

      self.emit(Instruction::LocalGet(len_local));
      self.emit(Instruction::I32Const(stride_shift));
      self.emit(Instruction::I32Shl);
      self.emit(Instruction::I32Const(16));
      self.emit(Instruction::I32Add);
      self.emit(Instruction::LocalSet(total_bytes));
    }

    let dst = self.emit_alloc_with_header(total_bytes, desc_id);
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Store(mem_i32(12)));

    if has_hash_index {
      self.emit(Instruction::LocalGet(dst));
      self.emit(Instruction::LocalGet(len_local));
      self.emit(Instruction::I32Const(stride_shift));
      self.emit(Instruction::Call(FN_HASHED_COLL_INIT_TRAILER));
    }
    dst
  }

  pub(crate) fn emit_alloc_list_of_len(&mut self, len_local: u32, desc_id: i32) -> u32 {
    self.emit_alloc_collection_of_len(len_local, 3, desc_id)
  }

  pub(in crate::perceus_codegen) fn emit_alloc_map_of_len(&mut self, len_local: u32, desc_id: i32) -> u32 {
    self.emit_alloc_collection_of_len(len_local, 4, desc_id)
  }

  /// Returns `true` when `emit_borrowed_hash(ty, ...)` is guaranteed to be 100% consistent
  /// with `emit_borrowed_equals(ty, ...)` for open-addressed `Map`/`Set` hash indexing.
  fn can_hash_index_type(&self, ty: &CalcitTypeAnnotation, depth: usize) -> bool {
    if depth > 8 {
      return false;
    }
    if let Some(expanded) = unwrap_schema_alias(ty) {
      return self.can_hash_index_type(expanded.as_ref(), depth + 1);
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
        self.can_hash_index_type(inner.as_ref(), depth + 1)
      }
      CalcitTypeAnnotation::Tuple(items) => items.iter().all(|t| self.can_hash_index_type(t.as_ref(), depth + 1)),
      CalcitTypeAnnotation::Map(k, v) => {
        self.can_hash_index_type(k.as_ref(), depth + 1) && self.can_hash_index_type(v.as_ref(), depth + 1)
      }
      CalcitTypeAnnotation::StructDef(s) => {
        s.generics.is_empty() && s.field_types.iter().all(|t| self.can_hash_index_type(t.as_ref(), depth + 1))
      }
      CalcitTypeAnnotation::EnumDef(e) => {
        e.generics().is_empty()
          && e
            .variants()
            .iter()
            .all(|v| v.payload_types().iter().all(|t| self.can_hash_index_type(t.as_ref(), depth + 1)))
      }
      CalcitTypeAnnotation::TypeRef(_, _) => {
        if let Some(s_layout) = self.registry.lookup_struct_spec(None, ty, None) {
          !self.component.is_resource_desc(s_layout.desc_id)
            && s_layout.fields.iter().all(|f| self.can_hash_index_type(f.ty.as_ref(), depth + 1))
        } else if let Some(e_layout) = self.registry.lookup_enum_spec(None, ty, None) {
          e_layout
            .variants
            .iter()
            .all(|v| v.payload_types.iter().all(|t| self.can_hash_index_type(t.as_ref(), depth + 1)))
        } else {
          false
        }
      }
      _ => false,
    }
  }

  fn emit_linear_find_index_body(
    &mut self,
    ptr_local: u32,
    len_local: u32,
    needle_local: u32,
    elem_ty: &CalcitTypeAnnotation,
    stride_shift: i32,
    depth: usize,
  ) -> Result<(), PerceusCodegenError> {
    let elem_val_ty = wasm_val_type(elem_ty);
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
      self.emit(Instruction::LocalGet(len_local));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      let cur_elem = self.alloc_local(elem_val_ty);
      self.emit_slot_addr(ptr_local, i_tmp, stride_shift);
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

      self.emit_inc_i32(i_tmp);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(found_idx));
    Ok(())
  }

  /// Looks up `needle_local` in a Set (`stride_shift = 3`) or Map (`stride_shift = 4`),
  /// pushing the matching entry index or `-1` onto the WASM stack.
  /// Uses the lazy open-addressed hash bucket trailer in O(1) when `len > 16`, and a
  /// zero-overhead inline linear scan when `len <= 16`.
  pub(super) fn emit_find_index_with_stride(
    &mut self,
    ptr_local: u32,
    needle_local: u32,
    elem_ty: &CalcitTypeAnnotation,
    stride_shift: i32,
    depth: usize,
  ) -> Result<(), PerceusCodegenError> {
    let saved_depth = self.block_depth;
    let elem_val_ty = wasm_val_type(elem_ty);
    let len_tmp = self.emit_load_collection_len(ptr_local);

    if !self.can_hash_index_type(elem_ty, 0) {
      self.emit_linear_find_index_body(ptr_local, len_tmp, needle_local, elem_ty, stride_shift, depth)?;
      debug_assert_eq!(self.block_depth, saved_depth);
      return Ok(());
    }

    let trailer_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(len_tmp));
    self.emit(Instruction::I32Const(HASH_INDEX_THRESHOLD));
    self.emit(Instruction::I32GtU);
    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      self.emit(Instruction::LocalGet(ptr_local));
      self.emit(Instruction::I32Const(stride_shift));
      self.emit(Instruction::Call(FN_HASHED_COLL_TRAILER));
    }
    self.emit(Instruction::Else);
    {
      self.emit(Instruction::I32Const(0));
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;
    self.emit(Instruction::LocalTee(trailer_tmp));

    self.emit(Instruction::If(BlockType::Result(ValType::I32)));
    self.block_depth += 1;
    {
      let mask_tmp = self.alloc_local(ValType::I32);
      let indexed_len_tmp = self.alloc_local(ValType::I32);
      let pos_tmp = self.alloc_local(ValType::I32);

      self.emit(Instruction::LocalGet(trailer_tmp));
      self.emit(Instruction::I32Load(mem_i32(4)));
      self.emit(Instruction::I32Const(HASH_INDEX_COOKIE_XOR));
      self.emit(Instruction::I32Xor);
      self.emit(Instruction::LocalSet(mask_tmp));

      self.emit(Instruction::LocalGet(trailer_tmp));
      self.emit(Instruction::I32Load(mem_i32(0)));
      self.emit(Instruction::LocalTee(indexed_len_tmp));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32Ne);
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      {
        // Fast O(1) incremental sync when exactly 1 new entry was appended after an active index.
        self.emit(Instruction::LocalGet(indexed_len_tmp));
        self.emit(Instruction::I32Const(0));
        self.emit(Instruction::I32GtU);
        self.emit(Instruction::LocalGet(indexed_len_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(len_tmp));
        self.emit(Instruction::I32Eq);
        self.emit(Instruction::I32And);
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          let last_elem = self.alloc_local(elem_val_ty);
          self.emit_slot_addr(ptr_local, indexed_len_tmp, stride_shift);
          self.emit_load_slot(16, elem_val_ty);
          self.emit(Instruction::LocalSet(last_elem));

          self.emit_borrowed_hash(elem_ty, last_elem, depth)?;
          self.emit(Instruction::LocalGet(mask_tmp));
          self.emit(Instruction::I32And);
          self.emit(Instruction::LocalSet(pos_tmp));

          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(trailer_tmp));
            self.emit(Instruction::LocalGet(pos_tmp));
            self.emit(Instruction::I32Const(2));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Load(mem_i32(8)));
            self.emit(Instruction::I32Eqz);
            self.emit(Instruction::BrIf(1));

            self.emit(Instruction::LocalGet(pos_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalGet(mask_tmp));
            self.emit(Instruction::I32And);
            self.emit(Instruction::LocalSet(pos_tmp));
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(trailer_tmp));
          self.emit(Instruction::LocalGet(pos_tmp));
          self.emit(Instruction::I32Const(2));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::I32Add);
          self.emit(Instruction::LocalGet(len_tmp));
          self.emit(Instruction::I32Store(mem_i32(8)));

          self.emit(Instruction::LocalGet(trailer_tmp));
          self.emit(Instruction::LocalGet(len_tmp));
          self.emit(Instruction::I32Store(mem_i32(0)));
        }
        self.emit(Instruction::Else);
        {
          // Full rebuild: zero all `(mask + 1) * 4` bucket bytes and insert `0..len`.
          self.emit(Instruction::LocalGet(trailer_tmp));
          self.emit(Instruction::I32Const(8));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalGet(mask_tmp));
          self.emit(Instruction::I32Const(1));
          self.emit(Instruction::I32Add);
          self.emit(Instruction::I32Const(2));
          self.emit(Instruction::I32Shl);
          self.emit(Instruction::MemoryFill(0));

          let k_tmp = self.alloc_local(ValType::I32);
          let cur_k = self.alloc_local(elem_val_ty);
          self.emit(Instruction::I32Const(0));
          self.emit(Instruction::LocalSet(k_tmp));
          self.emit(Instruction::Block(BlockType::Empty));
          self.emit(Instruction::Loop(BlockType::Empty));
          self.block_depth += 2;
          {
            self.emit(Instruction::LocalGet(k_tmp));
            self.emit(Instruction::LocalGet(len_tmp));
            self.emit(Instruction::I32GeU);
            self.emit(Instruction::BrIf(1));

            self.emit_slot_addr(ptr_local, k_tmp, stride_shift);
            self.emit_load_slot(16, elem_val_ty);
            self.emit(Instruction::LocalSet(cur_k));

            self.emit_borrowed_hash(elem_ty, cur_k, depth)?;
            self.emit(Instruction::LocalGet(mask_tmp));
            self.emit(Instruction::I32And);
            self.emit(Instruction::LocalSet(pos_tmp));

            self.emit(Instruction::Block(BlockType::Empty));
            self.emit(Instruction::Loop(BlockType::Empty));
            self.block_depth += 2;
            {
              self.emit(Instruction::LocalGet(trailer_tmp));
              self.emit(Instruction::LocalGet(pos_tmp));
              self.emit(Instruction::I32Const(2));
              self.emit(Instruction::I32Shl);
              self.emit(Instruction::I32Add);
              self.emit(Instruction::I32Load(mem_i32(8)));
              self.emit(Instruction::I32Eqz);
              self.emit(Instruction::BrIf(1));

              self.emit(Instruction::LocalGet(pos_tmp));
              self.emit(Instruction::I32Const(1));
              self.emit(Instruction::I32Add);
              self.emit(Instruction::LocalGet(mask_tmp));
              self.emit(Instruction::I32And);
              self.emit(Instruction::LocalSet(pos_tmp));
              self.emit(Instruction::Br(0));
            }
            self.emit(Instruction::End);
            self.emit(Instruction::End);
            self.block_depth -= 2;

            self.emit(Instruction::LocalGet(trailer_tmp));
            self.emit(Instruction::LocalGet(pos_tmp));
            self.emit(Instruction::I32Const(2));
            self.emit(Instruction::I32Shl);
            self.emit(Instruction::I32Add);
            self.emit(Instruction::LocalGet(k_tmp));
            self.emit(Instruction::I32Const(1));
            self.emit(Instruction::I32Add);
            self.emit(Instruction::I32Store(mem_i32(8)));

            self.emit_inc_i32(k_tmp);
            self.emit(Instruction::Br(0));
          }
          self.emit(Instruction::End);
          self.emit(Instruction::End);
          self.block_depth -= 2;

          self.emit(Instruction::LocalGet(trailer_tmp));
          self.emit(Instruction::LocalGet(len_tmp));
          self.emit(Instruction::I32Store(mem_i32(0)));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;
      }
      self.emit(Instruction::End);
      self.block_depth -= 1;

      // Open-addressed probe for `needle_local`.
      let found_idx = self.alloc_local(ValType::I32);
      let cand_idx = self.alloc_local(ValType::I32);
      let cand_elem = self.alloc_local(elem_val_ty);
      self.emit(Instruction::I32Const(-1));
      self.emit(Instruction::LocalSet(found_idx));

      self.emit_borrowed_hash(elem_ty, needle_local, depth)?;
      self.emit(Instruction::LocalGet(mask_tmp));
      self.emit(Instruction::I32And);
      self.emit(Instruction::LocalSet(pos_tmp));

      self.emit(Instruction::Block(BlockType::Empty));
      self.emit(Instruction::Loop(BlockType::Empty));
      self.block_depth += 2;
      {
        self.emit(Instruction::LocalGet(trailer_tmp));
        self.emit(Instruction::LocalGet(pos_tmp));
        self.emit(Instruction::I32Const(2));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::I32Add);
        self.emit(Instruction::I32Load(mem_i32(8)));
        self.emit(Instruction::LocalTee(cand_idx));
        self.emit(Instruction::I32Eqz);
        self.emit(Instruction::BrIf(1));

        self.emit(Instruction::LocalGet(cand_idx));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Sub);
        self.emit(Instruction::LocalTee(cand_idx));

        self.emit(Instruction::I32Const(stride_shift));
        self.emit(Instruction::I32Shl);
        self.emit(Instruction::LocalGet(ptr_local));
        self.emit(Instruction::I32Add);
        self.emit_load_slot(16, elem_val_ty);
        self.emit(Instruction::LocalSet(cand_elem));

        self.emit_borrowed_equals(elem_ty, cand_elem, needle_local, depth)?;
        self.emit(Instruction::If(BlockType::Empty));
        self.block_depth += 1;
        {
          self.emit(Instruction::LocalGet(cand_idx));
          self.emit(Instruction::LocalSet(found_idx));
          self.emit(Instruction::Br(2));
        }
        self.emit(Instruction::End);
        self.block_depth -= 1;

        self.emit(Instruction::LocalGet(pos_tmp));
        self.emit(Instruction::I32Const(1));
        self.emit(Instruction::I32Add);
        self.emit(Instruction::LocalGet(mask_tmp));
        self.emit(Instruction::I32And);
        self.emit(Instruction::LocalSet(pos_tmp));
        self.emit(Instruction::Br(0));
      }
      self.emit(Instruction::End);
      self.emit(Instruction::End);
      self.block_depth -= 2;

      self.emit(Instruction::LocalGet(found_idx));
    }
    self.emit(Instruction::Else);
    {
      self.emit_linear_find_index_body(ptr_local, len_tmp, needle_local, elem_ty, stride_shift, depth)?;
    }
    self.emit(Instruction::End);
    self.block_depth -= 1;

    debug_assert_eq!(self.block_depth, saved_depth);
    Ok(())
  }

  /// Validates `idx_f64 >= 0.0 && idx_f64 == trunc(idx_f64) && idx_f64 < f64(len_local)`
  /// (trapping on negative, fractional, NaN, or out-of-bounds indices, matching `&list:nth`),
  /// then converts `idx_f64` to a `u32` local.
  pub(in crate::perceus_codegen) fn emit_checked_list_index(&mut self, idx_f64_local: u32, len_local: u32) -> u32 {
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
    self.emit_trap_if();

    let idx_tmp = self.alloc_local(ValType::I32);
    self.emit(Instruction::LocalGet(idx_f64_local));
    self.emit(Instruction::I32TruncF64U);
    self.emit(Instruction::LocalSet(idx_tmp));
    idx_tmp
  }

  pub(in crate::perceus_codegen) fn emit_gt_locals(&mut self, ty: &CalcitTypeAnnotation, left_v: u32, right_v: u32) {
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
}
