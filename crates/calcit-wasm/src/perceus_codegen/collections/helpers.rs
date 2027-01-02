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
    debug_assert!(
      matches!(desc_id, DESC_LIST_SCALAR | DESC_LIST_HEAP),
      "emit_alloc_collection_of_len is only for flat List descriptors, got {desc_id}"
    );
    let total_bytes = self.alloc_local(ValType::I32);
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

    let dst = self.emit_alloc_with_header(total_bytes, desc_id);
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Store(mem_i32(8)));

    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::LocalGet(len_local));
    self.emit(Instruction::I32Store(mem_i32(12)));
    dst
  }

  pub(crate) fn emit_alloc_list_of_len(&mut self, len_local: u32, desc_id: i32) -> u32 {
    self.emit_alloc_collection_of_len(len_local, 3, desc_id)
  }

  /// Allocates an empty 16-byte HAMT outer root `[rc=1, (16<<16)|desc_id, len=0, root_ptr=0]`
  /// for `Set` (`DESC_SET_SCALAR`, `DESC_SET_HEAP`) or `Map` (`DESC_MAP_SS..=DESC_MAP_HH`).
  pub(in crate::perceus_codegen) fn emit_alloc_empty_hamt(&mut self, desc_id: i32) -> u32 {
    let kind_and_size = (MIN_ALLOC_BYTES << 16) | (desc_id & 0xFFFF);
    let dst = self.emit_alloc_header(MIN_ALLOC_BYTES, kind_and_size);
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Store(mem_i32(8)));
    self.emit(Instruction::LocalGet(dst));
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::I32Store(mem_i32(12)));
    dst
  }

  /// Pushes `val_local` onto the WASM stack encoded as raw 64-bit `i64` slot bits.
  pub(in crate::perceus_codegen) fn emit_push_slot_i64(&mut self, val_local: u32, val_ty: ValType) {
    self.emit(Instruction::LocalGet(val_local));
    match val_ty {
      ValType::F64 => self.emit(Instruction::I64ReinterpretF64),
      ValType::I32 => self.emit(Instruction::I64ExtendI32U),
      _ => unreachable!("only F64 and I32 value types are stored in HAMT slots"),
    }
  }

  /// Non-consuming `O(log32 N)` HAMT lookup in `map_local` for `key_local`,
  /// pushing the 24-byte HAMT entry pointer (`!= 0`, value at `+8`) or `0` when absent.
  pub(in crate::perceus_codegen) fn emit_map_find_entry(
    &mut self,
    map_local: u32,
    key_local: u32,
    key_ty: &CalcitTypeAnnotation,
  ) -> Result<(), PerceusCodegenError> {
    let key_vt = wasm_val_type(key_ty);
    let key_mode = hamt_slot_mode(key_ty);
    let hash_tmp = self.alloc_local(ValType::I32);
    self.emit_borrowed_hash(key_ty, key_local, 0)?;
    self.emit(Instruction::LocalSet(hash_tmp));

    self.emit(Instruction::LocalGet(map_local));
    self.emit_push_slot_i64(key_local, key_vt);
    self.emit(Instruction::LocalGet(hash_tmp));
    self.emit(Instruction::I32Const(key_mode));
    self.emit(Instruction::Call(FN_HAMT_MAP_GET));
    Ok(())
  }

  /// Non-consuming linear scan over a flat `List` (`list_local`), pushing the
  /// first matching element index (`0..len-1`) or `-1` when absent.
  pub(in crate::perceus_codegen) fn emit_list_find_index(
    &mut self,
    list_local: u32,
    needle_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<(), PerceusCodegenError> {
    let elem_vt = wasm_val_type(elem_ty);
    let len_tmp = self.emit_load_collection_len(list_local);
    let idx = self.alloc_local(ValType::I32);
    let found = self.alloc_local(ValType::I32);
    let cur = self.alloc_local(elem_vt);
    self.emit(Instruction::I32Const(0));
    self.emit(Instruction::LocalSet(idx));
    self.emit(Instruction::I32Const(-1));
    self.emit(Instruction::LocalSet(found));

    self.emit(Instruction::Block(BlockType::Empty));
    self.emit(Instruction::Loop(BlockType::Empty));
    self.block_depth += 2;
    {
      self.emit(Instruction::LocalGet(idx));
      self.emit(Instruction::LocalGet(len_tmp));
      self.emit(Instruction::I32GeU);
      self.emit(Instruction::BrIf(1));

      self.emit_slot_addr(list_local, idx, 3);
      self.emit_load_slot(16, elem_vt);
      self.emit(Instruction::LocalSet(cur));

      self.emit_borrowed_equals(elem_ty, cur, needle_local, 0)?;
      self.emit(Instruction::If(BlockType::Empty));
      self.block_depth += 1;
      self.emit(Instruction::LocalGet(idx));
      self.emit(Instruction::LocalSet(found));
      self.emit(Instruction::Br(2));
      self.emit(Instruction::End);
      self.block_depth -= 1;

      self.emit_inc_i32(idx);
      self.emit(Instruction::Br(0));
    }
    self.emit(Instruction::End);
    self.emit(Instruction::End);
    self.block_depth -= 2;

    self.emit(Instruction::LocalGet(found));
    Ok(())
  }

  /// Non-consuming `O(log32 N)` HAMT membership probe in `set_local` for `needle_local`,
  /// pushing `1` if present or `0` if absent.
  pub(in crate::perceus_codegen) fn emit_set_contains_local(
    &mut self,
    set_local: u32,
    needle_local: u32,
    elem_ty: &CalcitTypeAnnotation,
  ) -> Result<(), PerceusCodegenError> {
    let elem_vt = wasm_val_type(elem_ty);
    let key_mode = hamt_slot_mode(elem_ty);
    let hash_tmp = self.alloc_local(ValType::I32);
    self.emit_borrowed_hash(elem_ty, needle_local, 0)?;
    self.emit(Instruction::LocalSet(hash_tmp));

    self.emit(Instruction::LocalGet(set_local));
    self.emit_push_slot_i64(needle_local, elem_vt);
    self.emit(Instruction::LocalGet(hash_tmp));
    self.emit(Instruction::I32Const(key_mode));
    self.emit(Instruction::Call(FN_HAMT_SET_CONTAINS));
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
