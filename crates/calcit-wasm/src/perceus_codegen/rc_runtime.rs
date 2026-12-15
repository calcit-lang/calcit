//! Perceus reference-counting allocator, heap runtime helpers, structural equality/hash
//! dispatchers, `dyn Trait` vtable trampolines, and global ref initialization/teardown.

use super::*;

// ---------------------------------------------------------------------------
// Runtime Helper Function Builders
// ---------------------------------------------------------------------------

/// `$alloc(bytes: i32) -> i32`:
/// Aligns `bytes` to 8 bytes (min 16):
/// - Small blocks (`16..=1016` bytes): pops from the exact 8-byte size-class free list
///   or bump-allocates directly.
/// - Large blocks (`>= 1024` bytes, full `u32` capacity): searches/splits the
///   address-ordered coalescing large-block free list, or bump-allocates an 8-byte
///   prefix `[usable_bytes: u32, 0: u32]` immediately before the 8-byte aligned `ptr`.
///
/// Initializes `rc = 1` and increments `$live_allocs` and `$total_allocs`.
pub(super) fn build_rt_alloc() -> Function {
  // Param 0: bytes (i32)
  // Local 1: bucket (i32)
  // Local 2: head_or_prev (i32)
  // Local 3: ptr_or_cur (i32)
  // Local 4: new_end_or_usable (i32)
  // Local 5: cur_bytes_or_split (i32)
  // Local 6: chunk_bytes (i32)
  // Local 7: next_raw (i32)
  let mut f = Function::new([(7, ValType::I32)]);

  // Trap on negative sizes or sizes that would overflow 8-byte alignment + 8-byte large prefix.
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(i32::MAX - 15));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Unreachable);
  f.instruction(&Instruction::End);

  // bytes = (bytes + 7) & !7
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(7));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(-8));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(0));

  // if bytes <u MIN_ALLOC_BYTES { bytes = MIN_ALLOC_BYTES }
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
  f.instruction(&Instruction::LocalSet(0));
  f.instruction(&Instruction::End);

  // bucket = bytes >> 3
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32ShrU);
  f.instruction(&Instruction::LocalSet(1));

  // Small blocks (`bytes < 1024`): segregated 8-byte size classes.
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(FREE_LIST_BUCKETS));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // head_addr = FREE_LIST_TABLE_BASE + (bucket << 2)
    f.instruction(&Instruction::I32Const(FREE_LIST_TABLE_BASE));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(2));

    // ptr = load_i32(head_addr)
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      // Pop free list head: store_i32(head_addr, load_i32(ptr))
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Load(mem_i32(0)));
      f.instruction(&Instruction::I32Store(mem_i32(0)));

      // Initialize rc = 1 and size_tag = bytes
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Store(mem_i32(0)));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Store(mem_i32(4)));

      emit_inc_global(&mut f, GLOBAL_LIVE_ALLOCS);
      emit_inc_global(&mut f, GLOBAL_TOTAL_ALLOCS);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    // Bump-allocate small block from $heap_ptr.
    f.instruction(&Instruction::GlobalGet(GLOBAL_HEAP_PTR));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(4));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::MemorySize(0));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::I32Const(65535));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32ShrU);
      f.instruction(&Instruction::MemoryGrow(0));
      f.instruction(&Instruction::I32Const(-1));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::Unreachable);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::GlobalSet(GLOBAL_HEAP_PTR));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Store(mem_i32(0)));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Store(mem_i32(4)));

    emit_inc_global(&mut f, GLOBAL_LIVE_ALLOCS);
    emit_inc_global(&mut f, GLOBAL_TOTAL_ALLOCS);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Large blocks (`bytes >= 1024`): search address-ordered coalescing free list.
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(2)); // prev_raw = 0
  f.instruction(&Instruction::I32Const(LARGE_FREE_LIST_HEAD));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::LocalSet(3)); // cur_raw = head

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::LocalSet(4)); // cur_usable

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(7)); // next_raw

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      // Split remainder when `cur_usable - bytes >= LARGE_BLOCK_MIN_SPLIT_REM` (1032).
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_MIN_SPLIT_REM));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        // split_raw = cur_raw + 8 + bytes
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(5));

        // split_raw.usable = (cur_usable - bytes) - 8
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
        f.instruction(&Instruction::I32Sub);
        f.instruction(&Instruction::I32Store(mem_i32(0)));

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32Store(mem_i32(4)));

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::LocalSet(7));

        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Store(mem_i32(0)));

        // If roving finger pointed at `cur_raw`, advance it to `split_raw` (still in free list).
        f.instruction(&Instruction::GlobalGet(GLOBAL_LARGE_FREE_FINGER));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::GlobalSet(GLOBAL_LARGE_FREE_FINGER));
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::Else);
      {
        // Whole unlink of `cur_raw`: if roving finger pointed at `cur_raw`, step back to `prev_raw` (0 or valid node).
        f.instruction(&Instruction::GlobalGet(GLOBAL_LARGE_FREE_FINGER));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::GlobalSet(GLOBAL_LARGE_FREE_FINGER));
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Store(mem_i32(8)));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::I32Const(LARGE_FREE_LIST_HEAD));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Store(mem_i32(0)));
      }
      f.instruction(&Instruction::End);

      // ptr = cur_raw + 8
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalTee(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Store(mem_i32(0)));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_KIND_ONLY));
      f.instruction(&Instruction::I32Store(mem_i32(4)));

      emit_inc_global(&mut f, GLOBAL_LIVE_ALLOCS);
      emit_inc_global(&mut f, GLOBAL_TOTAL_ALLOCS);

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  // Bump-allocate large block: chunk_bytes = bytes + 8
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(6));

  f.instruction(&Instruction::GlobalGet(GLOBAL_HEAP_PTR));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Unreachable);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::MemorySize(0));
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Const(65535));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32ShrU);
    f.instruction(&Instruction::MemoryGrow(0));
    f.instruction(&Instruction::I32Const(-1));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::GlobalSet(GLOBAL_HEAP_PTR));

  // Prefix at raw_ptr: [bytes: u32, 0: u32]
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Store(mem_i32(0)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  // Object pointer = raw_ptr + 8
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Store(mem_i32(0)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_KIND_ONLY));
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  emit_inc_global(&mut f, GLOBAL_LIVE_ALLOCS);
  emit_inc_global(&mut f, GLOBAL_TOTAL_ALLOCS);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::End);
  f
}

/// `$free(ptr: i32)`:
/// Returns `ptr` to either the small size-class free list (`< 1024` bytes) or the
/// address-ordered coalescing large-block free list (`>= 1024` bytes), and decrements `$live_allocs`.
pub(super) fn build_rt_free() -> Function {
  // Param 0: ptr (i32)
  // Local 1: bucket (i32)
  // Local 2: head_or_prev (i32)
  // Local 3: raw_ptr (i32)
  // Local 4: cur_raw (i32)
  // Local 5: usable (i32)
  let mut f = Function::new([(5, ValType::I32)]);

  // bucket = ((load_i32(ptr + 4) >>> 16) & 0xFFFF) >>> 3
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32ShrU);
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32ShrU);
  f.instruction(&Instruction::LocalTee(1));

  f.instruction(&Instruction::I32Const(FREE_LIST_BUCKETS));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // head_addr = FREE_LIST_TABLE_BASE + (bucket << 2)
    f.instruction(&Instruction::I32Const(FREE_LIST_TABLE_BASE));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));

    // store_i32(ptr, load_i32(head_addr))
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::I32Store(mem_i32(0)));

    // store_i32(head_addr, ptr)
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Store(mem_i32(0)));
  }
  f.instruction(&Instruction::Else);
  {
    // raw_ptr = ptr - 8
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(3));

    // Start from roving finger when `finger != 0 && finger <u raw_ptr` so ascending-order
    // teardowns run in strictly O(1) per `$free` while preserving exact adjacency coalescing.
    f.instruction(&Instruction::GlobalGet(GLOBAL_LARGE_FREE_FINGER));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::GlobalGet(GLOBAL_LARGE_FREE_FINGER));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::GlobalGet(GLOBAL_LARGE_FREE_FINGER));
      f.instruction(&Instruction::LocalTee(2));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(2)); // prev_raw = 0
      f.instruction(&Instruction::I32Const(LARGE_FREE_LIST_HEAD));
      f.instruction(&Instruction::I32Load(mem_i32(0)));
      f.instruction(&Instruction::LocalSet(4)); // cur_raw = head
    }
    f.instruction(&Instruction::End);

    // Find insertion point in address-ordered free list: stop when cur_raw == 0 || cur_raw >=u raw_ptr
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::LocalSet(2));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(4));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    // Coalesce with immediate successor `cur_raw` if `cur_raw != 0 && raw_ptr + 8 + usable == cur_raw`.
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::LocalSet(5));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Load(mem_i32(0)));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(0)));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Store(mem_i32(8)));
    }
    f.instruction(&Instruction::End);

    // Link or coalesce with predecessor `prev_raw`.
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Load(mem_i32(0)));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Store(mem_i32(0)));

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::GlobalSet(GLOBAL_LARGE_FREE_FINGER));
      }
      f.instruction(&Instruction::Else);
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Store(mem_i32(8)));

        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::GlobalSet(GLOBAL_LARGE_FREE_FINGER));
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::Else);
    {
      f.instruction(&Instruction::I32Const(LARGE_FREE_LIST_HEAD));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Store(mem_i32(0)));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::GlobalSet(GLOBAL_LARGE_FREE_FINGER));
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  // live_allocs -= 1
  f.instruction(&Instruction::GlobalGet(GLOBAL_LIVE_ALLOCS));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::GlobalSet(GLOBAL_LIVE_ALLOCS));

  f.instruction(&Instruction::End);
  f
}

/// `$rc_dup(ptr: i32)`: increments `rc` if `ptr != 0`.
pub(super) fn build_rt_rc_dup() -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Store(mem_i32(0)));
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

/// `$rc_drop_children(ptr: i32)`:
/// Dispatches on the object's `desc_id` (`load_i32(ptr + 4) & 0xFFFF`) and
/// recursively calls `$rc_drop` on all heap-managed child fields, enum payloads,
/// closure captures, `List<T>`/`Set<T>` heap elements, or `Map<K, V>` heap keys/values.
pub(super) fn build_rt_rc_drop_children(registry: &TypeRegistry, resource_drop_hooks: &[(i32, u32)], import_offset: u32) -> Function {
  let rc_drop_idx = import_offset + FN_RC_DROP;
  let needs_struct_drop = registry.structs.iter().any(StructLayout::has_heap_fields);
  let needs_enum_drop = registry.enums.iter().any(EnumLayout::has_heap_payloads);
  let needs_closure_drop = registry.closures.iter().any(ClosureLayout::has_heap_captures);
  let needs_list_or_set_drop = registry.uses_heap_list || registry.uses_heap_set;
  let needs_map_drop = registry.uses_heap_map;
  let needs_ref_drop = registry.uses_heap_ref || registry.uses_buf_list;
  let needs_anon_enum_drop = registry.uses_anon_enum;
  let needs_existential_drop = registry.uses_any_box || registry.uses_dyn_box;
  let needs_resource_drop = !resource_drop_hooks.is_empty();
  if !needs_struct_drop
    && !needs_enum_drop
    && !needs_closure_drop
    && !needs_list_or_set_drop
    && !needs_map_drop
    && !needs_ref_drop
    && !needs_anon_enum_drop
    && !needs_existential_drop
    && !needs_resource_drop
  {
    let mut f = Function::new([]);
    f.instruction(&Instruction::End);
    return f;
  }

  // Param 0: ptr (i32)
  // Local 1: desc_id (i32)
  // Local 2: idx_or_variant (i32)
  // Local 3: len (i32)
  // Local 4: entry_addr (i32)
  let mut f = Function::new([(4, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::I32Const(0xFFFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(1));

  for &(res_desc_id, drop_import_idx) in resource_drop_hooks {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(res_desc_id));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      // Call `[resource-drop]` when `state != 0` (`1` = Owned & Alive, `2` = Borrowed from export).
      // Per Component Model Canonical ABI, borrowed handles received by an export must also be
      // released via `[resource-drop]` before the export returns (which frees the borrow slot
      // without dropping the host's underlying resource). `state == 0` means moved/consumed.
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(8)));
        f.instruction(&Instruction::Call(drop_import_idx));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  if needs_ref_drop {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_REF_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_BUF_LIST));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::Call(rc_drop_idx));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  if needs_anon_enum_drop {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_ANON_ENUM));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(2));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalTee(4));
        f.instruction(&Instruction::I32Load(mem_i32(20)));
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Load(mem_i32(24)));
        f.instruction(&Instruction::Call(rc_drop_idx));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  if needs_existential_drop {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_ANY));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_DYN_TRAIT));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::Call(rc_drop_idx));
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  if needs_list_or_set_drop {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      // len = load_i32(ptr + 8); idx = 0
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(2));

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::Call(rc_drop_idx));

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  if needs_map_drop {
    // DESC_MAP_SH (7), DESC_MAP_HS (8), DESC_MAP_HH (9)
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_MAP_SH));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_MAP_HH));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(2));

      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(4));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(4));

        // Drop heap key when desc_id is DESC_MAP_HS (8) or DESC_MAP_HH (9)
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(DESC_MAP_HS));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::Call(rc_drop_idx));
        f.instruction(&Instruction::End);

        // Drop heap value when desc_id is DESC_MAP_SH (7) or DESC_MAP_HH (9)
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(DESC_MAP_SH));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::LocalGet(1));
        f.instruction(&Instruction::I32Const(DESC_MAP_HH));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::I32Or);
        f.instruction(&Instruction::If(BlockType::Empty));
        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::I32Load(mem_i32(24)));
        f.instruction(&Instruction::Call(rc_drop_idx));
        f.instruction(&Instruction::End);

        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(2));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  for layout in &registry.closures {
    if !layout.has_heap_captures() {
      continue;
    }
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(layout.desc_id));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    for (idx, &(_, own)) in layout.captures.iter().enumerate() {
      if own.is_heap_managed() {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(ClosureLayout::capture_offset(idx))));
        f.instruction(&Instruction::Call(rc_drop_idx));
      }
    }
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  }

  for layout in &registry.structs {
    if !layout.has_heap_fields() {
      continue;
    }
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(layout.desc_id));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    for (idx, field) in layout.fields.iter().enumerate() {
      if field.ownership.is_heap_managed() {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(layout.field_offset(idx))));
        f.instruction(&Instruction::Call(rc_drop_idx));
      }
    }
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  }

  for layout in &registry.enums {
    if !layout.has_heap_payloads() {
      continue;
    }
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(layout.desc_id));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(2));
    for (v_idx, variant) in layout.variants.iter().enumerate() {
      if !variant.payloads.iter().any(|(_, own)| own.is_heap_managed()) {
        continue;
      }
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(v_idx as i32));
      f.instruction(&Instruction::I32Eq);
      f.instruction(&Instruction::If(BlockType::Empty));
      for (p_idx, (_, own)) in variant.payloads.iter().enumerate() {
        if own.is_heap_managed() {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Load(mem_i32(EnumLayout::payload_offset(p_idx))));
          f.instruction(&Instruction::Call(rc_drop_idx));
        }
      }
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  }

  f.instruction(&Instruction::End);
  f
}

/// `$rc_drop(ptr: i32)`:
/// Decrements `rc`; when `rc` reaches 0, recursively drops heap children and
/// returns the cell to the free list.
pub(super) fn build_rt_rc_drop() -> Function {
  // Param 0: ptr (i32)
  // Local 1: rc (i32)
  let mut f = Function::new([(1, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32GtS);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::I32Store(mem_i32(0)));
  }
  f.instruction(&Instruction::Else);
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(FN_RC_DROP_CHILDREN));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(FN_FREE));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::End);
  f
}

/// `$rc_drop_reuse(ptr: i32) -> i32`:
/// If `rc == 1`, keeps `rc == 1` and returns `ptr` for immediate in-place reuse.
/// If `rc > 1`, decrements `rc` and returns `0` so `ReuseAlloc` allocates fresh memory.
pub(super) fn build_rt_rc_drop_reuse() -> Function {
  // Param 0: ptr (i32)
  // Local 1: rc (i32)
  let mut f = Function::new([(1, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::LocalTee(1));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Shared (rc > 1): decrement rc and return null reuse token.
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::I32Store(mem_i32(0)));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::End);
  f
}

/// `$alloc_reuse(reuse_ptr: i32, bytes: i32) -> i32`:
/// When `reuse_ptr != 0`, verifies that the reused block's byte capacity matches
/// `bytes` (both for `< 1024`B small blocks and `>= 1024`B large blocks).
/// If matched, increments `$reuse_hits` and returns `reuse_ptr`; if mismatched,
/// frees `reuse_ptr` via `$free` and falls back to `$alloc(bytes)`.
pub(super) fn build_rt_alloc_reuse() -> Function {
  // Param 0: reuse_ptr (i32)
  // Param 1: bytes (i32)
  // Local 2: aligned_bytes (i32)
  // Local 3: size_tag (i32)
  // Local 4: old_cap (i32)
  let mut f = Function::new([(3, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(i32::MAX - 15));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      // aligned_bytes = max((bytes + 7) & -8, MIN_ALLOC_BYTES)
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(7));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(-8));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::LocalTee(2));
      f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::I32Const(MIN_ALLOC_BYTES));
      f.instruction(&Instruction::LocalSet(2));
      f.instruction(&Instruction::End);

      // size_tag = load_i32(reuse_ptr + 4) >>> 16
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(4)));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32ShrU);
      f.instruction(&Instruction::LocalSet(3));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
      f.instruction(&Instruction::I32LtU);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        // Small block target: require exact size_tag == aligned_bytes
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Eq);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(1));
          f.instruction(&Instruction::I32Store(mem_i32(0)));
          emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::Return);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::Else);
      {
        // Large block target: require size_tag >= FREE_LIST_MAX_BYTES and old_cap in [aligned_bytes, aligned_bytes + 1032)
        f.instruction(&Instruction::LocalGet(3));
        f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
          f.instruction(&Instruction::I32Sub);
          f.instruction(&Instruction::I32Load(mem_i32(0)));
          f.instruction(&Instruction::LocalTee(4));
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::If(BlockType::Empty));
          {
            f.instruction(&Instruction::LocalGet(4));
            f.instruction(&Instruction::LocalGet(2));
            f.instruction(&Instruction::I32Sub);
            f.instruction(&Instruction::I32Const(LARGE_BLOCK_MIN_SPLIT_REM));
            f.instruction(&Instruction::I32LtU);
            f.instruction(&Instruction::If(BlockType::Empty));
            {
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::I32Const(1));
              f.instruction(&Instruction::I32Store(mem_i32(0)));
              emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
              f.instruction(&Instruction::LocalGet(0));
              f.instruction(&Instruction::Return);
            }
            f.instruction(&Instruction::End);
          }
          f.instruction(&Instruction::End);
        }
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);

    // Mismatched capacity: reclaim old shell before allocating fresh block.
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(FN_FREE));
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::End);
  f
}

pub(super) fn build_rt_getter(global_idx: u32) -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::GlobalGet(global_idx));
  f.instruction(&Instruction::End);
  f
}

pub(super) fn emit_inc_global(f: &mut Function, global_idx: u32) {
  f.instruction(&Instruction::GlobalGet(global_idx));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::GlobalSet(global_idx));
}

pub(super) fn emit_header_word1_const_desc(f: &mut Function, aligned_bytes_local: u32, desc_id: i32) {
  f.instruction(&Instruction::LocalGet(aligned_bytes_local));
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
  f.instruction(&Instruction::LocalGet(aligned_bytes_local));
  f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(desc_id & 0xFFFF));
  f.instruction(&Instruction::I32Or);
}

pub(super) fn emit_header_word1_local_desc(f: &mut Function, aligned_bytes_local: u32, desc_id_local: u32) {
  f.instruction(&Instruction::LocalGet(aligned_bytes_local));
  f.instruction(&Instruction::I32Const(LARGE_BLOCK_SIZE_TAG));
  f.instruction(&Instruction::LocalGet(aligned_bytes_local));
  f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
  f.instruction(&Instruction::I32LtU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::LocalGet(desc_id_local));
  f.instruction(&Instruction::I32Const(0xFFFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::I32Or);
}

/// `$str_from_rodata(src_addr: i32, byte_len: i32) -> i32`:
/// Allocates an RC UTF-8 `String` `[rc=1, kind_and_size, byte_len, ...utf8_bytes]`
/// and copies `byte_len` bytes from static linear-memory rodata at `src_addr`.
pub(super) fn build_rt_str_from_rodata() -> Function {
  // Param 0: src_addr (i32)
  // Param 1: byte_len (i32)
  // Local 2: aligned_bytes (i32)
  // Local 3: ptr (i32)
  let mut f = Function::new([(2, ValType::I32)]);

  // aligned_bytes = (12 + byte_len + 7) & -8 = (byte_len + 19) & -8 (>= 16 for byte_len >= 0)
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(19));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(-8));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalTee(2));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(3));
  emit_header_word1_const_desc(&mut f, 2, DESC_STRING);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::End);
  f
}

/// `$str_concat(a: i32, b: i32) -> i32`:
/// Allocates a fresh RC UTF-8 `String` concatenating `a` and `b`, then drops both
/// consumed operands `a` and `b`.
pub(super) fn build_rt_str_concat() -> Function {
  // Param 0: a (i32)
  // Param 1: b (i32)
  // Local 2: len_a (i32)
  // Local 3: len_b (i32)
  // Local 4: total_len (i32)
  // Local 5: aligned_bytes (i32)
  // Local 6: dst (i32)
  let mut f = Function::new([(5, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(2));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(4));

  f.instruction(&Instruction::I32Const(19));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(-8));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalTee(5));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(6));
  emit_header_word1_const_desc(&mut f, 5, DESC_STRING);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(12));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::Call(FN_RC_DROP));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::End);
  f
}

/// `$str_eq_borrow(a: i32, b: i32) -> i32`:
/// Non-consuming structural byte equality check on two UTF-8 `String` pointers.
pub(super) fn build_rt_str_eq_borrow() -> Function {
  // Param 0: a (i32)
  // Param 1: b (i32)
  // Local 2: len (i32)
  // Local 3: i (i32)
  let mut f = Function::new([(2, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::I32Xor);
  f.instruction(&Instruction::I32Const(0xFFFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(2));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::I32Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(12)));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(12)));

    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::End);
  f
}

/// `$str_char_count(s: i32) -> f64`:
/// Counts Unicode scalar values (`char`s) in UTF-8 `String` `s` (matching Calcit
/// `s.chars().count()`), drops `s`, and returns the count as `f64`.
pub(super) fn build_rt_str_char_count() -> Function {
  // Param 0: s (i32)
  // Local 1: len (i32)
  // Local 2: i (i32)
  // Local 3: chars (i32)
  let mut f = Function::new([(3, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(1));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    // Every UTF-8 Unicode scalar starts with a leading byte `(b & 0xC0) != 0x80`.
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(12)));
    f.instruction(&Instruction::I32Const(0xC0));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Const(0x80));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::F64ConvertI32U);
  f.instruction(&Instruction::End);
  f
}

/// `$list_prepare_append` / `$list_prepare_prepend` `(xs: i32, desc_id: i32) -> i32`:
/// Prepares a `List<T>` buffer with `len + 1` live slots:
/// - When `rc == 1` and `len < cap`, mutates `xs` in place (incrementing `$reuse_hits`).
/// - When `rc == 1` and `len == cap`, grows capacity (`max(4, cap * 2)`), moves
///   existing elements without child RC traffic, and recycles `xs` via `$free`.
/// - When `rc > 1`, allocates a fresh persistent buffer, copies existing elements
///   (calling `$rc_dup` on heap elements), and decrements `xs` via `$rc_drop`.
pub(super) fn build_rt_list_prepare_push(is_prepend: bool) -> Function {
  // Param 0: xs (i32)
  // Param 1: desc_id (i32)
  // Local 2: len (i32)
  // Local 3: cap (i32)
  // Local 4: new_cap (i32)
  // Local 5: aligned_bytes (i32)
  // Local 6: dst (i32)
  // Local 7: i (i32)
  let mut f = Function::new([(6, ValType::I32)]);
  let copy_dst_offset: i32 = if is_prepend { 24 } else { 16 };

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(2));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(3));

  // Check unique ownership: load_i32(xs + 0) == 1
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // Fast path: len < cap -> in-place reuse!
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      if is_prepend {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(0));
        f.instruction(&Instruction::I32GtU);
        f.instruction(&Instruction::If(BlockType::Empty));
        {
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(24));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(0));
          f.instruction(&Instruction::I32Const(16));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
        }
        f.instruction(&Instruction::End);
      }

      // Update desc_id in header word 1 while preserving size_tag.
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(4)));
      f.instruction(&Instruction::I32Const(-65536));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0xFFFF));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::I32Store(mem_i32(4)));

      // len += 1
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    // Unique owner grow (rc == 1 && len == cap): new_cap = select(4, cap << 1, cap < 2)
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalTee(4));

    // aligned_bytes = 16 + (new_cap << 3)
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(5));

    f.instruction(&Instruction::Call(FN_ALLOC));
    f.instruction(&Instruction::LocalTee(6));
    emit_header_word1_local_desc(&mut f, 5, 1);
    f.instruction(&Instruction::I32Store(mem_i32(4)));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Const(copy_dst_offset));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    }
    f.instruction(&Instruction::End);

    // Transfer element ownership directly; free only the old backing cell.
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(FN_FREE));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Shared persistent copy (rc > 1): new_cap = len + 1
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(4));

  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(5));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(6));
  emit_header_word1_local_desc(&mut f, 5, 1);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Const(copy_dst_offset));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(7));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(3));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(16)));
        f.instruction(&Instruction::Call(FN_RC_DUP));

        f.instruction(&Instruction::LocalGet(7));
        f.instruction(&Instruction::I32Const(1));
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::LocalSet(7));
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::End);
  f
}

pub(super) fn emit_map_entry_rc_dups(f: &mut Function, desc_local: u32, entry_addr_local: u32) {
  // Key is heap when desc == DESC_MAP_HS (8) or DESC_MAP_HH (9)
  f.instruction(&Instruction::LocalGet(desc_local));
  f.instruction(&Instruction::I32Const(DESC_MAP_HS));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(entry_addr_local));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::Call(FN_RC_DUP));
  f.instruction(&Instruction::End);

  // Value is heap when desc == DESC_MAP_SH (7) or DESC_MAP_HH (9)
  f.instruction(&Instruction::LocalGet(desc_local));
  f.instruction(&Instruction::I32Const(DESC_MAP_SH));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(desc_local));
  f.instruction(&Instruction::I32Const(DESC_MAP_HH));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(entry_addr_local));
  f.instruction(&Instruction::I32Load(mem_i32(24)));
  f.instruction(&Instruction::Call(FN_RC_DUP));
  f.instruction(&Instruction::End);
}

pub(super) fn emit_map_entry_rc_drops(f: &mut Function, desc_local: u32, entry_addr_local: u32) {
  f.instruction(&Instruction::LocalGet(desc_local));
  f.instruction(&Instruction::I32Const(DESC_MAP_HS));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(entry_addr_local));
  f.instruction(&Instruction::I32Load(mem_i32(16)));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(desc_local));
  f.instruction(&Instruction::I32Const(DESC_MAP_SH));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(desc_local));
  f.instruction(&Instruction::I32Const(DESC_MAP_HH));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(entry_addr_local));
  f.instruction(&Instruction::I32Load(mem_i32(24)));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::End);
}

/// `$map_prepare_insert(m: i32, desc_id: i32, count_reuse: i32) -> i32`:
/// Prepares a `Map<K, V>` buffer to write a new `(K, V)` entry at index `old_len`:
/// - `rc == 1 && len < cap`: mutates in place (optionally incrementing `$reuse_hits`).
/// - `rc == 1 && len == cap`: grows buffer without child RC churn and frees `m`.
/// - `rc > 1`: allocates persistent copy, `$rc_dup`s shared heap keys/values, and `$rc_drop`s `m`.
pub(super) fn build_rt_map_prepare_insert() -> Function {
  // Params: 0=m, 1=desc_id, 2=count_reuse
  // Locals: 3=len, 4=cap, 5=new_cap, 6=aligned_bytes, 7=dst, 8=i, 9=entry_addr
  let mut f = Function::new([(7, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(12)));
  f.instruction(&Instruction::LocalSet(4));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(4)));
      f.instruction(&Instruction::I32Const(-65536));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(0xFFFF));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::I32Or);
      f.instruction(&Instruction::I32Store(mem_i32(4)));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::If(BlockType::Empty));
      emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    // Unique grow: new_cap = select(4, cap << 1, cap < 2)
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::Select);
    f.instruction(&Instruction::LocalTee(5));

    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(6));

    f.instruction(&Instruction::Call(FN_ALLOC));
    f.instruction(&Instruction::LocalTee(7));
    emit_header_word1_local_desc(&mut f, 6, 1);
    f.instruction(&Instruction::I32Store(mem_i32(4)));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Store(mem_i32(12)));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(FN_FREE));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Shared persistent copy (rc > 1): new_cap = len + 1
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(5));

  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(6));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(7));
  emit_header_word1_local_desc(&mut f, 6, 1);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(8));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(9));

      emit_map_entry_rc_dups(&mut f, 1, 9);

      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::End);
  f
}

/// `$map_prepare_overwrite(m: i32, idx: i32, desc_id: i32, count_reuse: i32) -> i32`:
/// Prepares a `Map<K, V>` buffer to overwrite existing entry `idx` with new `(K, V)`:
/// - `rc == 1`: drops the old heap key & value at `idx`, updates `desc_id`, increments
///   `$reuse_hits` when `count_reuse != 0`, and returns `m` for in-place write.
/// - `rc > 1`: allocates persistent copy, `$rc_dup`s all entries except `idx`, drops `m`,
///   and returns `dst` for writing the replacement `(K, V)` at `idx`.
pub(super) fn build_rt_map_prepare_overwrite() -> Function {
  // Params: 0=m, 1=idx, 2=desc_id, 3=count_reuse
  // Locals: 4=len, 5=aligned_bytes, 6=dst, 7=j, 8=entry_addr, 9=old_desc
  let mut f = Function::new([(6, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(4)));
    f.instruction(&Instruction::I32Const(0xFFFF));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalSet(9));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(8));

    emit_map_entry_rc_drops(&mut f, 9, 8);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(4)));
    f.instruction(&Instruction::I32Const(-65536));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(0xFFFF));
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::I32Store(mem_i32(4)));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::If(BlockType::Empty));
    emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Shared persistent copy (rc > 1)
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(4));

  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(5));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(6));
  emit_header_word1_local_desc(&mut f, 5, 2);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(7));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(8));
      emit_map_entry_rc_dups(&mut f, 2, 8);
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(7));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::End);
  f
}

/// `$map_remove_at(m: i32, idx: i32, desc_id: i32) -> i32`:
/// Removes entry `idx` from `Map<K, V>` (in place when `rc == 1`, persistent copy when `rc > 1`).
pub(super) fn build_rt_map_remove_at() -> Function {
  // Params: 0=m, 1=idx, 2=desc_id
  // Locals: 3=len, 4=new_len, 5=rem, 6=aligned_bytes, 7=dst, 8=j, 9=entry_addr, 10=old_desc
  let mut f = Function::new([(8, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::I32Const(0xFFFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(10));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));

    emit_map_entry_rc_drops(&mut f, 10, 9);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::I32Const(32));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(4));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Shared persistent copy (rc > 1)
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(4));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(6));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(7));
  emit_header_word1_local_desc(&mut f, 6, 2);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(8));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(9));

    emit_map_entry_rc_dups(&mut f, 2, 9);

    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(8));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::End);
  f
}

/// `$set_remove_at(s: i32, idx: i32, desc_id: i32) -> i32`:
/// Removes element `idx` from `Set<T>` (in place when `rc == 1`, persistent copy when `rc > 1`).
pub(super) fn build_rt_set_remove_at() -> Function {
  // Params: 0=s, 1=idx, 2=desc_id
  // Locals: 3=len, 4=new_len, 5=rem, 6=aligned_bytes, 7=dst, 8=j, 9=old_desc
  let mut f = Function::new([(7, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(3));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalTee(4));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(4)));
  f.instruction(&Instruction::I32Const(0xFFFF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(9));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::LocalGet(9));
    f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::I32Or);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::Call(FN_RC_DROP));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Shared persistent copy (rc > 1)
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32Shl);
  f.instruction(&Instruction::I32Const(16));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(6));

  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(7));
  emit_header_word1_local_desc(&mut f, 6, 2);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(12)));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32GtU);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32Add);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::I32Shl);
    f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalSet(8));
    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(7));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(3));
      f.instruction(&Instruction::I32Shl);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::I32Load(mem_i32(16)));
      f.instruction(&Instruction::Call(FN_RC_DUP));

      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::End);
  f
}

pub(super) fn build_global_fn_wrapper(info: &UserFnInfo) -> Function {
  // Param 0: env_ptr (i32)
  // Params 1..=N: info.param_types (CallDynamic always passes Owned arguments)
  let has_borrowed = info.borrowed_heap_params.iter().any(|&b| b);
  let mut f = if has_borrowed {
    Function::new([(1, info.ret_type)])
  } else {
    Function::new([])
  };
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(FN_RC_DROP));
  for i in 0..info.param_types.len() {
    f.instruction(&Instruction::LocalGet((1 + i) as u32));
  }
  f.instruction(&Instruction::Call(info.func_idx));
  if has_borrowed {
    let ret_tmp = (1 + info.param_types.len()) as u32;
    f.instruction(&Instruction::LocalSet(ret_tmp));
    for (i, &is_borrowed) in info.borrowed_heap_params.iter().enumerate() {
      if is_borrowed {
        f.instruction(&Instruction::LocalGet((1 + i) as u32));
        f.instruction(&Instruction::Call(FN_RC_DROP));
      }
    }
    f.instruction(&Instruction::LocalGet(ret_tmp));
  }
  f.instruction(&Instruction::End);
  f
}

pub(super) struct RtCallShiftReencoder {
  import_offset: u32,
}

impl wasm_encoder::reencode::Reencode for RtCallShiftReencoder {
  type Error = std::convert::Infallible;

  fn function_index(&mut self, func: u32) -> Result<u32, wasm_encoder::reencode::Error<Self::Error>> {
    if func < RUNTIME_FN_COUNT {
      Ok(func + self.import_offset)
    } else {
      Ok(func)
    }
  }
}

pub(super) fn emit_rt_fn(code_sec: &mut CodeSection, f: Function, import_offset: u32) {
  if import_offset == 0 {
    code_sec.function(&f);
    return;
  }
  let mut tmp_mod = Module::new();
  let mut tmp_ty = TypeSection::new();
  tmp_ty.ty().function([], []);
  let mut tmp_fn = FunctionSection::new();
  tmp_fn.function(0);
  let mut tmp_code = CodeSection::new();
  tmp_code.function(&f);
  tmp_mod.section(&tmp_ty);
  tmp_mod.section(&tmp_fn);
  tmp_mod.section(&tmp_code);
  let bytes = tmp_mod.finish();
  for payload in wasmparser::Parser::new(0).parse_all(&bytes) {
    if let wasmparser::Payload::CodeSectionEntry(body) = payload.expect("valid internal runtime WASM function") {
      let mut reencoder = RtCallShiftReencoder { import_offset };
      wasm_encoder::reencode::Reencode::parse_function_body(&mut reencoder, code_sec, body)
        .expect("reencode runtime WASM function with import offset");
      return;
    }
  }
  unreachable!("temporary CodeSection always contains 1 function");
}

/// `$str_char_to_byte(s: i32, char_idx: i32) -> i32`:
/// Non-consuming borrow helper returning the UTF-8 byte offset (`0..=byte_len`)
/// corresponding to `char_idx` Unicode scalar values in `s`.
pub(super) fn build_rt_str_char_to_byte() -> Function {
  // Params: 0=s, 1=char_idx
  // Locals: 2=byte_len, 3=byte_off, 4=seen, 5=b, 6=step
  let mut f = Function::new([(5, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::I32LeS);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(2));

  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I32Load8U(mem_u8(12)));
    f.instruction(&Instruction::LocalTee(5));

    // step = b < 0x80 ? 1 : (b < 0xE0 ? 2 : (b < 0xF0 ? 3 : 4))
    f.instruction(&Instruction::I32Const(0x80));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0xE0));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::I32Const(0xF0));
    f.instruction(&Instruction::I32LtU);
    f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
    f.instruction(&Instruction::I32Const(3));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::LocalSet(6));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(6));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalSet(3));
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::End);
  f
}

pub(super) fn emit_scratch_literal_return(f: &mut Function, text: &[u8]) {
  for (i, &b) in text.iter().enumerate() {
    f.instruction(&Instruction::I32Const(F64_FMT_SCRATCH_BASE + (i as i32)));
    f.instruction(&Instruction::I32Const(b as i32));
    f.instruction(&Instruction::I32Store8(mem_u8(0)));
  }
  f.instruction(&Instruction::I32Const(F64_FMT_SCRATCH_BASE));
  f.instruction(&Instruction::I32Const(text.len() as i32));
  f.instruction(&Instruction::Call(FN_STR_FROM_RODATA));
  f.instruction(&Instruction::Return);
}

/// `$f64_to_str(val: f64) -> i32`:
/// Formats `val` as a fresh Perceus RC `DESC_STRING` (`NaN`, `inf`, `-inf`, `-0`,
/// integers, fixed decimals in `[1e-6, 1e16)`, and scientific notation outside that range).
pub(super) fn build_rt_f64_to_str(number_format_idx: Option<u32>) -> Function {
  let Some(number_format_idx) = number_format_idx else {
    let mut f = Function::new([]);
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);
    return f;
  };
  // Param 0: val (f64)
  let mut f = Function::new([]);

  // NaN
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Ne);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_scratch_literal_return(&mut f, b"NaN");
  f.instruction(&Instruction::End);

  // +inf
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_scratch_literal_return(&mut f, b"inf");
  f.instruction(&Instruction::End);

  // -inf
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::NEG_INFINITY)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_scratch_literal_return(&mut f, b"-inf");
  f.instruction(&Instruction::End);

  // -0.0
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I64ReinterpretF64);
  f.instruction(&Instruction::I64Const(i64::MIN));
  f.instruction(&Instruction::I64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  emit_scratch_literal_return(&mut f, b"-0");
  f.instruction(&Instruction::End);

  // Finite value: call `number-format.wasm`'s exact Rust `f64::to_string()`.
  // `RtCallShiftReencoder` only shifts indices `< RUNTIME_FN_COUNT`, so pass `number_format_idx` directly.
  f.instruction(&Instruction::I32Const(crate::number_format::NUMBER_SCRATCH));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(crate::number_format::NUMBER_SCRATCH));
  f.instruction(&Instruction::Call(number_format_idx));
  f.instruction(&Instruction::Call(FN_STR_FROM_RODATA));
  f.instruction(&Instruction::End);
  f
}

/// `$pow_f64(base: f64, exp: f64) -> f64`:
/// Pure-WASM IEEE-754 exponentiation supporting integer fast paths, exact roots,
/// large/infinite exponents, and general real `exp2(exp * log2(base))`.
pub(super) fn build_rt_pow_f64() -> Function {
  // Params: 0=base(f64), 1=exp(f64)
  // Locals (i32): 2=neg, 3=n, 4=i, 5=n1, 6=n2
  // Locals (i64): 7=bits
  // Locals (f64): 8=acc, 9=cur, 10=sign, 11=abs_base, 12=m, 13=u, 14=u2, 15=z, 16=term
  let mut f = Function::new([(5, ValType::I32), (1, ValType::I64), (9, ValType::F64)]);

  // IEEE-754: pow(x, ±0.0) == 1.0 and pow(1.0, y) == 1.0 (even when the other arg is NaN).
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // NaN propagation
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Ne);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Ne);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::NAN)));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // IEEE-754: pow(-1.0, ±inf) == 1.0
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // Fast exact binary exponentiation for finite integer exponents in [-2147483647, 2147483647].
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Trunc);
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::F64Const(Ieee64::from(2_147_483_647.0)));
  f.instruction(&Instruction::F64Le);
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Lt);
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Abs);
    f.instruction(&Instruction::I32TruncF64U);
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
    f.instruction(&Instruction::LocalSet(8));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalSet(9));

    f.instruction(&Instruction::Block(BlockType::Empty));
    f.instruction(&Instruction::Loop(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::BrIf(1));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::LocalGet(8));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::F64Mul);
      f.instruction(&Instruction::LocalSet(8));
      f.instruction(&Instruction::End);

      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::LocalGet(9));
      f.instruction(&Instruction::F64Mul);
      f.instruction(&Instruction::LocalSet(9));

      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::I32Const(1));
      f.instruction(&Instruction::I32ShrU);
      f.instruction(&Instruction::LocalSet(3));
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
    f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::F64Div);
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Exact square/fourth-root fast paths when base > 0.0
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Gt);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.5)));
    f.instruction(&Instruction::F64Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Sqrt);
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(-0.5)));
    f.instruction(&Instruction::F64Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Sqrt);
    f.instruction(&Instruction::F64Div);
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.25)));
    f.instruction(&Instruction::F64Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Sqrt);
    f.instruction(&Instruction::F64Sqrt);
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(-0.25)));
    f.instruction(&Instruction::F64Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::F64Sqrt);
    f.instruction(&Instruction::F64Sqrt);
    f.instruction(&Instruction::F64Div);
    f.instruction(&Instruction::Return);
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  // Zero base (`±0.0`)
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Gt);
    f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Determine sign and |base|; negative base with non-integer finite exponent yields NaN.
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::LocalSet(10));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::LocalSet(11));

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Lt);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Abs);
    f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
    f.instruction(&Instruction::F64Ne);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::F64Trunc);
      f.instruction(&Instruction::F64Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::F64Const(Ieee64::from(f64::NAN)));
      f.instruction(&Instruction::Return);
      f.instruction(&Instruction::End);

      // Odd large integer check: exp * 0.5 != trunc(exp * 0.5)
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::F64Const(Ieee64::from(0.5)));
      f.instruction(&Instruction::F64Mul);
      f.instruction(&Instruction::LocalTee(15));
      f.instruction(&Instruction::LocalGet(15));
      f.instruction(&Instruction::F64Trunc);
      f.instruction(&Instruction::F64Ne);
      f.instruction(&Instruction::If(BlockType::Empty));
      f.instruction(&Instruction::F64Const(Ieee64::from(-1.0)));
      f.instruction(&Instruction::LocalSet(10));
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  // |base| == 1.0 (e.g. pow(-1.0, 1e20) == 1.0)
  f.instruction(&Instruction::LocalGet(11));
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // Infinite |base| or infinite exp
  f.instruction(&Instruction::LocalGet(11));
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Gt);
    f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::LocalGet(10));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // (abs_base > 1.0) == (exp > 0.0) -> +inf else 0.0
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
    f.instruction(&Instruction::F64Gt);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::F64Gt);
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
    f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
    f.instruction(&Instruction::Else);
    f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // General finite positive base `abs_base` and finite `exp`: compute `log2(abs_base)`.
  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::LocalSet(3));
  f.instruction(&Instruction::LocalGet(11));
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::from_bits(0x0010_0000_0000_0000))));
  f.instruction(&Instruction::F64Lt);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(11));
    f.instruction(&Instruction::F64Const(Ieee64::from(4_503_599_627_370_496.0)));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::LocalSet(11));
    f.instruction(&Instruction::I32Const(-52));
    f.instruction(&Instruction::LocalSet(3));
  }
  f.instruction(&Instruction::End);

  // Extract biased IEEE-754 exponent and mantissa m in [1.0, 2.0)
  f.instruction(&Instruction::LocalGet(11));
  f.instruction(&Instruction::I64ReinterpretF64);
  f.instruction(&Instruction::LocalTee(7));
  f.instruction(&Instruction::I64Const(52));
  f.instruction(&Instruction::I64ShrU);
  f.instruction(&Instruction::I32WrapI64);
  f.instruction(&Instruction::I32Const(0x7FF));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::I32Const(1023));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::I64Const(0x000F_FFFF_FFFF_FFFF));
  f.instruction(&Instruction::I64And);
  f.instruction(&Instruction::I64Const(0x3FF0_0000_0000_0000));
  f.instruction(&Instruction::I64Or);
  f.instruction(&Instruction::F64ReinterpretI64);
  f.instruction(&Instruction::LocalTee(12));
  f.instruction(&Instruction::F64Const(Ieee64::from(std::f64::consts::SQRT_2)));
  f.instruction(&Instruction::F64Gt);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(12));
    f.instruction(&Instruction::F64Const(Ieee64::from(0.5)));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::LocalSet(12));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));
  }
  f.instruction(&Instruction::End);

  // ln(m) = 2 * u * sum_{j=0..7} u^(2j) / (2j + 1), where u = (m - 1) / (m + 1), |u| <= 0.1716
  f.instruction(&Instruction::LocalGet(12));
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::F64Sub);
  f.instruction(&Instruction::LocalGet(12));
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::F64Add);
  f.instruction(&Instruction::F64Div);
  f.instruction(&Instruction::LocalTee(13));
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::LocalSet(14));

  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::LocalSet(16)); // term = u
  f.instruction(&Instruction::LocalGet(13));
  f.instruction(&Instruction::LocalSet(8)); // acc = u
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::LocalSet(4)); // denom = 3..=17 step 2
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(17));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(16));
    f.instruction(&Instruction::LocalGet(14));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::LocalTee(16));
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::F64ConvertI32U);
    f.instruction(&Instruction::F64Div);
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::F64Add);
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  // z = exp * (k + 2.0 * acc * LOG2_E)
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::F64ConvertI32S);
  f.instruction(&Instruction::LocalGet(8));
  f.instruction(&Instruction::F64Const(Ieee64::from(2.0 * std::f64::consts::LOG2_E)));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::F64Add);
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::LocalTee(15));

  f.instruction(&Instruction::F64Const(Ieee64::from(1024.0)));
  f.instruction(&Instruction::F64Ge);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(15));
  f.instruction(&Instruction::F64Const(Ieee64::from(-1075.0)));
  f.instruction(&Instruction::F64Le);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::F64Const(Ieee64::from(0.0)));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  // Split z = n + r with n = nearest(z) in [-1075, 1024], t = r * LN_2 in [-0.3466, 0.3466]
  f.instruction(&Instruction::LocalGet(15));
  f.instruction(&Instruction::F64Nearest);
  f.instruction(&Instruction::LocalTee(9));
  f.instruction(&Instruction::I32TruncF64S);
  f.instruction(&Instruction::LocalSet(3));

  f.instruction(&Instruction::LocalGet(15));
  f.instruction(&Instruction::LocalGet(9));
  f.instruction(&Instruction::F64Sub);
  f.instruction(&Instruction::F64Const(Ieee64::from(std::f64::consts::LN_2)));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::LocalSet(13)); // t

  // exp(t) = sum_{i=0..14} t^i / i!
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::LocalSet(16)); // term = 1.0
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::LocalSet(8)); // acc = 1.0
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::LocalSet(4));
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(14));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(16));
    f.instruction(&Instruction::LocalGet(13));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::F64ConvertI32U);
    f.instruction(&Instruction::F64Div);
    f.instruction(&Instruction::LocalTee(16));
    f.instruction(&Instruction::LocalGet(8));
    f.instruction(&Instruction::F64Add);
    f.instruction(&Instruction::LocalSet(8));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  // Scale by 2^n via two normal IEEE-754 factors 2^n1 * 2^n2 (n1 = clamp(n, -1022, 1023), n2 = n - n1)
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(1023));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Const(1023));
  f.instruction(&Instruction::I32LtS);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::LocalTee(5));
  f.instruction(&Instruction::I32Const(-1022));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(-1022));
  f.instruction(&Instruction::I32GtS);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Sub);
  f.instruction(&Instruction::LocalSet(6));

  f.instruction(&Instruction::LocalGet(8));
  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::I32Const(1023));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I64ExtendI32U);
  f.instruction(&Instruction::I64Const(52));
  f.instruction(&Instruction::I64Shl);
  f.instruction(&Instruction::F64ReinterpretI64);
  f.instruction(&Instruction::F64Mul);

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(1023));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I64ExtendI32U);
  f.instruction(&Instruction::I64Const(52));
  f.instruction(&Instruction::I64Shl);
  f.instruction(&Instruction::F64ReinterpretI64);
  f.instruction(&Instruction::F64Mul);

  f.instruction(&Instruction::LocalGet(10));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::End);
  f
}

/// `$wasi_write_all(fd: i32, ptr: i32, len: i32)`:
/// Writes all `len` bytes at `ptr` to WASI descriptor `fd` via `wasi_snapshot_preview1::fd_write`
/// (imported at WASM function index `0` when `wasi == true`), using scratch `0..12`.
pub(super) fn build_rt_wasi_write_all(wasi_enabled: bool) -> Function {
  if !wasi_enabled {
    let mut f = Function::new([]);
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);
    return f;
  }
  // Params: 0=fd, 1=ptr, 2=len
  // Local: 3=nwritten
  let mut f = Function::new([(1, ValType::I32)]);
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::BrIf(1));

    // ciovec { buf: 0, buf_len: 4 }, nwritten at 8
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Store(mem_i32(0)));

    f.instruction(&Instruction::I32Const(4));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Store(mem_i32(0)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::Call(0)); // imported `wasi_snapshot_preview1::fd_write`
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Load(mem_i32(0)));
    f.instruction(&Instruction::LocalTee(3));
    f.instruction(&Instruction::I32Eqz);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::If(BlockType::Empty));
    f.instruction(&Instruction::Unreachable);
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(1));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Sub);
    f.instruction(&Instruction::LocalSet(2));
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);
  f
}

/// Rejects boxing `defunion` values whose reachable members include >= 2 unboxed
/// scalar kinds (`Bool`, `Number`, `Tag`) that collide in WASM's scalar ABI.
/// Uses `checked_members()` so nested unions resolve relative to each union's
/// declaring namespace regardless of the call-site annotation namespace.
pub(super) fn reject_colliding_scalar_union_box(
  owner: &str,
  val_ty: &CalcitTypeAnnotation,
  precomputed_key: &str,
) -> Result<(), PerceusCodegenError> {
  use calcit_core::calcit::UnionMemberKind;

  let (union_name, union_def) = if let Some(union_name) = precomputed_key.strip_prefix("union:") {
    let union_ty = CalcitTypeAnnotation::TypeRef(Arc::from(union_name), Arc::new(vec![]));
    match union_ty.resolve_to_union() {
      Some(def) => (union_name.to_owned(), def),
      None => return Ok(()),
    }
  } else if let Some(def) = val_ty.resolve_to_union() {
    (def.name.to_string(), def)
  } else {
    return Ok(());
  };

  let members = union_def
    .checked_members()
    .map_err(|err| PerceusCodegenError::new(owner, format!("E_WASM_NIL_TYPE_EVIDENCE: {err}")))?;
  let mut kinds = std::collections::BTreeSet::new();
  for member in members {
    match member.kind {
      UnionMemberKind::Bool => {
        kinds.insert("bool");
      }
      UnionMemberKind::Number => {
        kinds.insert("number");
      }
      UnionMemberKind::Tag => {
        kinds.insert("tag");
      }
      _ => {}
    }
  }
  if kinds.len() >= 2 {
    let list: Vec<&str> = kinds.into_iter().collect();
    return Err(PerceusCodegenError::new(
      owner,
      format!(
        "E_WASM_NIL_TYPE_EVIDENCE: any:box on union `{union_name}` cannot distinguish unboxed scalar members ({}) in the current WASM scalar ABI; narrow with `match` before boxing",
        list.join(", ")
      ),
    ));
  }
  Ok(())
}

/// `$any_eq_borrow(a_ptr: i32, b_ptr: i32) -> i32`:
/// Non-consuming structural equality helper for `DESC_ANY` existential boxes.
/// Emitted once as a standalone WASM function so recursive containers holding `Any`
/// (`List<Any>`, nominal structs/enums with `Any` fields) invoke `Call(FN_ANY_EQ_BORROW)`
/// instead of infinitely re-expanding inline `Any` type-tag branches.
pub(super) fn build_rt_any_eq_borrow(
  env: &CompileEnv<'_>,
  type_sec: &mut TypeSection,
  sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let any_ty = Arc::new(CalcitTypeAnnotation::Any);
  let dummy_fn = PerceusFn {
    params: vec![
      PerceusParam {
        sym: Arc::from("a"),
        idx: 0,
        ty: any_ty.clone(),
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: calcit_core::perceus_rc::ParamOwnership::Owned,
      },
      PerceusParam {
        sym: Arc::from("b"),
        idx: 1,
        ty: any_ty,
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: calcit_core::perceus_rc::ParamOwnership::Owned,
      },
    ],
    rest_param: None,
    return_ty: Arc::new(CalcitTypeAnnotation::Bool),
    body: Vec::new(),
    export_kind: TypedExportKind::Normal,
    stats: Default::default(),
  };
  let mut cg = FnCodegen::new("$any_eq_borrow", &dummy_fn, false, env, type_sec, sig_cache);
  let a_local = 0u32;
  let b_local = 1u32;

  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
  cg.block_depth += 1;
  cg.emit(Instruction::I32Const(1));
  cg.emit(Instruction::Else);
  {
    let tag_a = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(a_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(tag_a));
    cg.emit(Instruction::LocalGet(b_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
    cg.block_depth += 1;
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::Else);
    {
      let mut open_ifs = 0usize;
      for (&tag_id, concrete_ty) in &env.registry.boxed_any_types {
        cg.emit(Instruction::LocalGet(tag_a));
        cg.emit(Instruction::I32Const(tag_id));
        cg.emit(Instruction::I32Eq);
        cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
        cg.block_depth += 1;
        open_ifs += 1;
        let v_ty = wasm_val_type(concrete_ty.as_ref());
        let pa = cg.alloc_local(v_ty);
        cg.emit(Instruction::LocalGet(a_local));
        cg.emit_load_slot(16, v_ty);
        cg.emit(Instruction::LocalSet(pa));
        let pb = cg.alloc_local(v_ty);
        cg.emit(Instruction::LocalGet(b_local));
        cg.emit_load_slot(16, v_ty);
        cg.emit(Instruction::LocalSet(pb));
        cg.emit_borrowed_equals(concrete_ty.as_ref(), pa, pb, 0)?;
        cg.emit(Instruction::Else);
      }
      cg.emit(Instruction::I32Const(0));
      for _ in 0..open_ifs {
        cg.emit(Instruction::End);
        cg.block_depth -= 1;
      }
    }
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;
  Ok(cg.finish())
}

/// `$dispatch_eq_borrow(a_ptr: i32, b_ptr: i32) -> i32`:
/// Descriptor-dispatched borrowed structural equality across nominal `Struct`s,
/// nominal `Enum`s (including recursive ADTs such as `NicheLink`), `DESC_ANON_ENUM`,
/// `DESC_STRING`/`DESC_BUFFER`, and `DESC_ANY`.
pub(super) fn build_rt_dispatch_eq_borrow(
  env: &CompileEnv<'_>,
  type_sec: &mut TypeSection,
  sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let any_ty = Arc::new(CalcitTypeAnnotation::Any);
  let dummy_fn = PerceusFn {
    params: vec![
      PerceusParam {
        sym: Arc::from("a"),
        idx: 0,
        ty: any_ty.clone(),
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: calcit_core::perceus_rc::ParamOwnership::Owned,
      },
      PerceusParam {
        sym: Arc::from("b"),
        idx: 1,
        ty: any_ty,
        ownership: RcOwnershipClass::HeapManaged,
        param_ownership: calcit_core::perceus_rc::ParamOwnership::Owned,
      },
    ],
    rest_param: None,
    return_ty: Arc::new(CalcitTypeAnnotation::Bool),
    body: Vec::new(),
    export_kind: TypedExportKind::Normal,
    stats: Default::default(),
  };
  let mut cg = FnCodegen::new("$dispatch_eq_borrow", &dummy_fn, false, env, type_sec, sig_cache);
  let a_local = 0u32;
  let b_local = 1u32;

  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  cg.emit(Instruction::I32Const(1));
  cg.emit(Instruction::Return);
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::I32Eqz);
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::I32Eqz);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  cg.emit(Instruction::I32Const(0));
  cg.emit(Instruction::Return);
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  let desc_a = cg.alloc_local(ValType::I32);
  let desc_b = cg.alloc_local(ValType::I32);
  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::I32Load(mem_i32(4)));
  cg.emit(Instruction::I32Const(0xFFFF));
  cg.emit(Instruction::I32And);
  cg.emit(Instruction::LocalTee(desc_a));
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::I32Load(mem_i32(4)));
  cg.emit(Instruction::I32Const(0xFFFF));
  cg.emit(Instruction::I32And);
  cg.emit(Instruction::LocalTee(desc_b));
  cg.emit(Instruction::I32Ne);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    // Empty Lists, Sets, and Maps with different element/key/value ownership descriptors
    // (e.g. `([])` as DESC_LIST_SCALAR vs `List<String>` as DESC_LIST_HEAP, or `(&{})` as
    // DESC_MAP_SS vs `Map<Number, String>` as DESC_MAP_SH) are structurally equal when
    // both have length 0.
    for (lo, hi) in [
      (DESC_LIST_SCALAR, DESC_LIST_HEAP),
      (DESC_SET_SCALAR, DESC_SET_HEAP),
      (DESC_MAP_SS, DESC_MAP_HH),
    ] {
      cg.emit(Instruction::LocalGet(desc_a));
      cg.emit(Instruction::I32Const(lo));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::LocalGet(desc_a));
      cg.emit(Instruction::I32Const(hi));
      cg.emit(Instruction::I32LeU);
      cg.emit(Instruction::I32And);
      cg.emit(Instruction::LocalGet(desc_b));
      cg.emit(Instruction::I32Const(lo));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::LocalGet(desc_b));
      cg.emit(Instruction::I32Const(hi));
      cg.emit(Instruction::I32LeU);
      cg.emit(Instruction::I32And);
      cg.emit(Instruction::I32And);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      cg.emit(Instruction::LocalGet(a_local));
      cg.emit(Instruction::I32Load(mem_i32(8)));
      cg.emit(Instruction::I32Eqz);
      cg.emit(Instruction::LocalGet(b_local));
      cg.emit(Instruction::I32Load(mem_i32(8)));
      cg.emit(Instruction::I32Eqz);
      cg.emit(Instruction::I32And);
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }

    // Nominal enums with the same `base_key` can be monomorphized into distinct
    // `desc_id`s when an unconstructed variant carries `Never` (for example,
    // `(Result :ok &unit)` as `Result<Unit, Never>` vs `(wait-ms 0)` as
    // `Result<Unit, String>`). Compare them structurally when both descriptors
    // belong to the same enum family and the active variant's payload classes match.
    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    enum EnumPayloadEqClass {
      HeapPtr,
      F64,
      Bool,
      Tag,
      Nil,
      Unit,
      StructDef,
      EnumDef,
      Never,
      OtherI32,
    }
    fn classify_enum_payload_eq(ty: &CalcitTypeAnnotation, vt: ValType, own: RcOwnershipClass) -> EnumPayloadEqClass {
      if let CalcitTypeAnnotation::TypeSlot(slot) = ty
        && let Some(resolved) = resolve_type_slot(slot.as_ref())
      {
        return classify_enum_payload_eq(resolved.as_ref(), vt, own);
      }
      if let Some(expanded) = unwrap_schema_alias(ty) {
        return classify_enum_payload_eq(expanded.as_ref(), vt, own);
      }
      if own.is_heap_managed() && vt == ValType::I32 {
        return EnumPayloadEqClass::HeapPtr;
      }
      if vt == ValType::F64 {
        return EnumPayloadEqClass::F64;
      }
      match ty {
        CalcitTypeAnnotation::Bool => EnumPayloadEqClass::Bool,
        CalcitTypeAnnotation::Tag => EnumPayloadEqClass::Tag,
        CalcitTypeAnnotation::Nil => EnumPayloadEqClass::Nil,
        CalcitTypeAnnotation::Unit => EnumPayloadEqClass::Unit,
        CalcitTypeAnnotation::StructDef(_) => EnumPayloadEqClass::StructDef,
        CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), calcit_core::Calcit::Tag(t) if t.ref_str() == "struct-def") => {
          EnumPayloadEqClass::StructDef
        }
        CalcitTypeAnnotation::EnumDef(_) => EnumPayloadEqClass::EnumDef,
        CalcitTypeAnnotation::Custom(c) if matches!(c.as_ref(), calcit_core::Calcit::Tag(t) if t.ref_str() == "enum-def") => {
          EnumPayloadEqClass::EnumDef
        }
        CalcitTypeAnnotation::Never => EnumPayloadEqClass::Never,
        _ => EnumPayloadEqClass::OtherI32,
      }
    }

    let mut enum_groups: Vec<(&str, Vec<&EnumLayout>)> = Vec::new();
    for layout in &env.registry.enums {
      if let Some((_, group)) = enum_groups.iter_mut().find(|(k, _)| *k == layout.base_key.as_str()) {
        group.push(layout);
      } else {
        enum_groups.push((layout.base_key.as_str(), vec![layout]));
      }
    }
    for (_, group) in enum_groups {
      if group.len() < 2 {
        continue;
      }
      // Check if both `desc_a` and `desc_b` belong to this enum family.
      for (i, layout) in group.iter().enumerate() {
        cg.emit(Instruction::LocalGet(desc_a));
        cg.emit(Instruction::I32Const(layout.desc_id));
        cg.emit(Instruction::I32Eq);
        if i > 0 {
          cg.emit(Instruction::I32Or);
        }
      }
      for (i, layout) in group.iter().enumerate() {
        cg.emit(Instruction::LocalGet(desc_b));
        cg.emit(Instruction::I32Const(layout.desc_id));
        cg.emit(Instruction::I32Eq);
        if i > 0 {
          cg.emit(Instruction::I32Or);
        }
      }
      cg.emit(Instruction::I32And);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      {
        let tag_a = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalGet(a_local));
        cg.emit(Instruction::I32Load(mem_i32(8)));
        cg.emit(Instruction::LocalTee(tag_a));
        cg.emit(Instruction::LocalGet(b_local));
        cg.emit(Instruction::I32Load(mem_i32(8)));
        cg.emit(Instruction::I32Ne);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::Return);
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        let num_variants = group[0].variants.len();
        for v_idx in 0..num_variants {
          cg.emit(Instruction::LocalGet(tag_a));
          cg.emit(Instruction::I32Const(v_idx as i32));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Empty));
          cg.block_depth += 1;
          {
            let mut buckets: Vec<(Vec<EnumPayloadEqClass>, Vec<i32>)> = Vec::new();
            for layout in &group {
              let Some(variant) = layout.variants.get(v_idx) else {
                continue;
              };
              let classes: Vec<EnumPayloadEqClass> = variant
                .payloads
                .iter()
                .enumerate()
                .map(|(p_idx, &(vt, own))| classify_enum_payload_eq(variant.payload_types[p_idx].as_ref(), vt, own))
                .collect();
              if classes.contains(&EnumPayloadEqClass::Never) {
                continue;
              }
              if let Some((_, desc_ids)) = buckets.iter_mut().find(|(c, _)| *c == classes) {
                desc_ids.push(layout.desc_id);
              } else {
                buckets.push((classes, vec![layout.desc_id]));
              }
            }
            for (classes, desc_ids) in buckets {
              if desc_ids.len() < 2 {
                continue;
              }
              for (i, &did) in desc_ids.iter().enumerate() {
                cg.emit(Instruction::LocalGet(desc_a));
                cg.emit(Instruction::I32Const(did));
                cg.emit(Instruction::I32Eq);
                if i > 0 {
                  cg.emit(Instruction::I32Or);
                }
              }
              for (i, &did) in desc_ids.iter().enumerate() {
                cg.emit(Instruction::LocalGet(desc_b));
                cg.emit(Instruction::I32Const(did));
                cg.emit(Instruction::I32Eq);
                if i > 0 {
                  cg.emit(Instruction::I32Or);
                }
              }
              cg.emit(Instruction::I32And);
              cg.emit(Instruction::If(BlockType::Empty));
              cg.block_depth += 1;
              {
                for (p_idx, &cls) in classes.iter().enumerate() {
                  let offset = EnumLayout::payload_offset(p_idx);
                  match cls {
                    EnumPayloadEqClass::HeapPtr => {
                      cg.emit(Instruction::LocalGet(a_local));
                      cg.emit(Instruction::I32Load(mem_i32(offset)));
                      cg.emit(Instruction::LocalGet(b_local));
                      cg.emit(Instruction::I32Load(mem_i32(offset)));
                      cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
                    }
                    EnumPayloadEqClass::F64 => {
                      cg.emit(Instruction::LocalGet(a_local));
                      cg.emit(Instruction::F64Load(mem_f64(offset)));
                      cg.emit(Instruction::LocalGet(b_local));
                      cg.emit(Instruction::F64Load(mem_f64(offset)));
                      cg.emit(Instruction::F64Eq);
                    }
                    _ => {
                      cg.emit(Instruction::LocalGet(a_local));
                      cg.emit(Instruction::I32Load(mem_i32(offset)));
                      cg.emit(Instruction::LocalGet(b_local));
                      cg.emit(Instruction::I32Load(mem_i32(offset)));
                      cg.emit(Instruction::I32Eq);
                    }
                  }
                  cg.emit(Instruction::I32Eqz);
                  cg.emit(Instruction::If(BlockType::Empty));
                  cg.block_depth += 1;
                  cg.emit(Instruction::I32Const(0));
                  cg.emit(Instruction::Return);
                  cg.emit(Instruction::End);
                  cg.block_depth -= 1;
                }
                cg.emit(Instruction::I32Const(1));
                cg.emit(Instruction::Return);
              }
              cg.emit(Instruction::End);
              cg.block_depth -= 1;
            }
            // Cross-compare Option<Nil> (`Some nil`) against Option<Nullable(T)> (`Some (Option::none)`).
            let nil_descs: Vec<i32> = group
              .iter()
              .filter(|l| {
                l.variants
                  .get(v_idx)
                  .is_some_and(|v| v.payload_types.len() == 1 && matches!(v.payload_types[0].as_ref(), CalcitTypeAnnotation::Nil))
              })
              .map(|l| l.desc_id)
              .collect();
            let nullable_descs: Vec<(i32, i32)> = group
              .iter()
              .filter_map(|l| {
                let v = l.variants.get(v_idx)?;
                if v.payload_types.len() == 1
                  && let CalcitTypeAnnotation::Nullable(inner, _) = v.payload_types[0].as_ref()
                {
                  let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![inner.clone()]));
                  let none_idx = env
                    .registry
                    .lookup_enum_spec(None, &opt_ty, None)
                    .and_then(|ol| ol.resolve_variant_index(&EdnTag::new("none"), None))
                    .unwrap_or(0) as i32;
                  Some((l.desc_id, none_idx))
                } else {
                  None
                }
              })
              .collect();
            if !nil_descs.is_empty() && !nullable_descs.is_empty() {
              for (null_local, nil_d, null_d) in [(b_local, desc_a, desc_b), (a_local, desc_b, desc_a)] {
                for &(null_desc, none_idx) in &nullable_descs {
                  for (i, &did) in nil_descs.iter().enumerate() {
                    cg.emit(Instruction::LocalGet(nil_d));
                    cg.emit(Instruction::I32Const(did));
                    cg.emit(Instruction::I32Eq);
                    if i > 0 {
                      cg.emit(Instruction::I32Or);
                    }
                  }
                  cg.emit(Instruction::LocalGet(null_d));
                  cg.emit(Instruction::I32Const(null_desc));
                  cg.emit(Instruction::I32Eq);
                  cg.emit(Instruction::I32And);
                  cg.emit(Instruction::If(BlockType::Empty));
                  cg.block_depth += 1;
                  cg.emit(Instruction::LocalGet(null_local));
                  cg.emit(Instruction::I32Load(mem_i32(EnumLayout::payload_offset(0))));
                  cg.emit(Instruction::I32Load(mem_i32(8)));
                  cg.emit(Instruction::I32Const(none_idx));
                  cg.emit(Instruction::I32Eq);
                  cg.emit(Instruction::Return);
                  cg.emit(Instruction::End);
                  cg.block_depth -= 1;
                }
              }
            }
            cg.emit(Instruction::I32Const(0));
            cg.emit(Instruction::Return);
          }
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
        }
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::Return);
      }
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }
  }
  cg.emit(Instruction::I32Const(0));
  cg.emit(Instruction::Return);
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // String & Buffer
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_STRING));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_BUFFER));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::Call(FN_STR_EQ_BORROW));
  cg.emit(Instruction::Return);
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // Any
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_ANY));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::Call(FN_ANY_EQ_BORROW));
  cg.emit(Instruction::Return);
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // AnonymousEnum
  if env.registry.uses_anon_enum {
    let number_any_tag = env.registry.any_type_ids.get("number").copied().unwrap_or(-1);
    cg.emit(Instruction::LocalGet(desc_a));
    cg.emit(Instruction::I32Const(DESC_ANON_ENUM));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    {
      let arity = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::LocalGet(a_local));
      cg.emit(Instruction::I32Load(mem_i32(8)));
      cg.emit(Instruction::LocalGet(b_local));
      cg.emit(Instruction::I32Load(mem_i32(8)));
      cg.emit(Instruction::I32Ne);
      cg.emit(Instruction::LocalGet(a_local));
      cg.emit(Instruction::I32Load(mem_i32(12)));
      cg.emit(Instruction::LocalTee(arity));
      cg.emit(Instruction::LocalGet(b_local));
      cg.emit(Instruction::I32Load(mem_i32(12)));
      cg.emit(Instruction::I32Ne);
      cg.emit(Instruction::I32Or);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      let i_tmp = cg.alloc_local(ValType::I32);
      let sa = cg.alloc_local(ValType::I32);
      let sb = cg.alloc_local(ValType::I32);
      let t_id = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(i_tmp));
      cg.emit(Instruction::Block(BlockType::Empty));
      cg.emit(Instruction::Loop(BlockType::Empty));
      cg.block_depth += 2;
      {
        cg.emit(Instruction::LocalGet(i_tmp));
        cg.emit(Instruction::LocalGet(arity));
        cg.emit(Instruction::I32GeU);
        cg.emit(Instruction::BrIf(1));

        cg.emit(Instruction::LocalGet(a_local));
        cg.emit(Instruction::LocalGet(i_tmp));
        cg.emit(Instruction::I32Const(4));
        cg.emit(Instruction::I32Shl);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalSet(sa));

        cg.emit(Instruction::LocalGet(b_local));
        cg.emit(Instruction::LocalGet(i_tmp));
        cg.emit(Instruction::I32Const(4));
        cg.emit(Instruction::I32Shl);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalSet(sb));

        cg.emit(Instruction::LocalGet(sa));
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::LocalTee(t_id));
        cg.emit(Instruction::LocalGet(sb));
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::I32Ne);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::Return);
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.emit(Instruction::LocalGet(sa));
        cg.emit(Instruction::I32Load(mem_i32(20)));
        cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
        cg.block_depth += 1;
        {
          cg.emit(Instruction::LocalGet(sa));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::LocalGet(sb));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
        }
        cg.emit(Instruction::Else);
        {
          cg.emit(Instruction::LocalGet(t_id));
          cg.emit(Instruction::I32Const(number_any_tag));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
          cg.block_depth += 1;
          cg.emit(Instruction::LocalGet(sa));
          cg.emit(Instruction::F64Load(mem_f64(24)));
          cg.emit(Instruction::LocalGet(sb));
          cg.emit(Instruction::F64Load(mem_f64(24)));
          cg.emit(Instruction::F64Eq);
          cg.emit(Instruction::Else);
          cg.emit(Instruction::LocalGet(sa));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::LocalGet(sb));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
        }
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.emit(Instruction::I32Eqz);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::Return);
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.emit(Instruction::LocalGet(i_tmp));
        cg.emit(Instruction::I32Const(1));
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalSet(i_tmp));
        cg.emit(Instruction::Br(0));
      }
      cg.emit(Instruction::End);
      cg.emit(Instruction::End);
      cg.block_depth -= 2;
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::Return);
    }
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  // List (DESC_LIST_SCALAR = 2, DESC_LIST_HEAP = 3)
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_LIST_SCALAR));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_LIST_HEAP));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let len = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(a_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(len));
    cg.emit(Instruction::LocalGet(b_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;

    let i_tmp = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(i_tmp));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(i_tmp));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      let off = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::LocalGet(i_tmp));
      cg.emit(Instruction::I32Const(3));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::LocalSet(off));

      cg.emit(Instruction::LocalGet(desc_a));
      cg.emit(Instruction::I32Const(DESC_LIST_HEAP));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
      cg.block_depth += 1;
      {
        cg.emit(Instruction::LocalGet(a_local));
        cg.emit(Instruction::LocalGet(off));
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::LocalGet(b_local));
        cg.emit(Instruction::LocalGet(off));
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
      }
      cg.emit(Instruction::Else);
      {
        cg.emit(Instruction::LocalGet(a_local));
        cg.emit(Instruction::LocalGet(off));
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::F64Load(mem_f64(16)));
        cg.emit(Instruction::LocalGet(b_local));
        cg.emit(Instruction::LocalGet(off));
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::F64Load(mem_f64(16)));
        cg.emit(Instruction::F64Eq);
      }
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      cg.emit(Instruction::I32Eqz);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      cg.emit(Instruction::LocalGet(i_tmp));
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(i_tmp));
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // Set (DESC_SET_SCALAR = 4, DESC_SET_HEAP = 5): order-independent equality
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_SET_SCALAR));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_SET_HEAP));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let len = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(a_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(len));
    cg.emit(Instruction::LocalGet(b_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;

    let i_tmp = cg.alloc_local(ValType::I32);
    let j_tmp = cg.alloc_local(ValType::I32);
    let found = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(i_tmp));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(i_tmp));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(found));
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(j_tmp));
      cg.emit(Instruction::Block(BlockType::Empty));
      cg.emit(Instruction::Loop(BlockType::Empty));
      cg.block_depth += 2;
      {
        cg.emit(Instruction::LocalGet(j_tmp));
        cg.emit(Instruction::LocalGet(len));
        cg.emit(Instruction::I32GeU);
        cg.emit(Instruction::BrIf(1));

        cg.emit(Instruction::LocalGet(desc_a));
        cg.emit(Instruction::I32Const(DESC_SET_HEAP));
        cg.emit(Instruction::I32Eq);
        cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
        cg.block_depth += 1;
        {
          cg.emit(Instruction::LocalGet(a_local));
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::I32Const(3));
          cg.emit(Instruction::I32Shl);
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::I32Load(mem_i32(16)));
          cg.emit(Instruction::LocalGet(b_local));
          cg.emit(Instruction::LocalGet(j_tmp));
          cg.emit(Instruction::I32Const(3));
          cg.emit(Instruction::I32Shl);
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::I32Load(mem_i32(16)));
          cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
        }
        cg.emit(Instruction::Else);
        {
          cg.emit(Instruction::LocalGet(a_local));
          cg.emit(Instruction::LocalGet(i_tmp));
          cg.emit(Instruction::I32Const(3));
          cg.emit(Instruction::I32Shl);
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::F64Load(mem_f64(16)));
          cg.emit(Instruction::LocalGet(b_local));
          cg.emit(Instruction::LocalGet(j_tmp));
          cg.emit(Instruction::I32Const(3));
          cg.emit(Instruction::I32Shl);
          cg.emit(Instruction::I32Add);
          cg.emit(Instruction::F64Load(mem_f64(16)));
          cg.emit(Instruction::F64Eq);
        }
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(1));
        cg.emit(Instruction::LocalSet(found));
        cg.emit(Instruction::Br(2));
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.emit(Instruction::LocalGet(j_tmp));
        cg.emit(Instruction::I32Const(1));
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalSet(j_tmp));
        cg.emit(Instruction::Br(0));
      }
      cg.emit(Instruction::End);
      cg.emit(Instruction::End);
      cg.block_depth -= 2;

      cg.emit(Instruction::LocalGet(found));
      cg.emit(Instruction::I32Eqz);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      cg.emit(Instruction::LocalGet(i_tmp));
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(i_tmp));
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // Map (DESC_MAP_SS..HH = 6..9): order-independent key/value equality
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_MAP_SS));
  cg.emit(Instruction::I32GeU);
  cg.emit(Instruction::LocalGet(desc_a));
  cg.emit(Instruction::I32Const(DESC_MAP_HH));
  cg.emit(Instruction::I32LeU);
  cg.emit(Instruction::I32And);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let len = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(a_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(len));
    cg.emit(Instruction::LocalGet(b_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;

    let k_heap = cg.alloc_local(ValType::I32);
    let v_heap = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(desc_a));
    cg.emit(Instruction::I32Const(DESC_MAP_HS));
    cg.emit(Instruction::I32GeU);
    cg.emit(Instruction::LocalSet(k_heap));
    cg.emit(Instruction::LocalGet(desc_a));
    cg.emit(Instruction::I32Const(DESC_MAP_SH));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::LocalGet(desc_a));
    cg.emit(Instruction::I32Const(DESC_MAP_HH));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::I32Or);
    cg.emit(Instruction::LocalSet(v_heap));

    let i_tmp = cg.alloc_local(ValType::I32);
    let j_tmp = cg.alloc_local(ValType::I32);
    let matched = cg.alloc_local(ValType::I32);
    let ea = cg.alloc_local(ValType::I32);
    let eb = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(i_tmp));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(i_tmp));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      cg.emit(Instruction::LocalGet(a_local));
      cg.emit(Instruction::LocalGet(i_tmp));
      cg.emit(Instruction::I32Const(4));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(ea));

      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(matched));
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(j_tmp));
      cg.emit(Instruction::Block(BlockType::Empty));
      cg.emit(Instruction::Loop(BlockType::Empty));
      cg.block_depth += 2;
      {
        cg.emit(Instruction::LocalGet(j_tmp));
        cg.emit(Instruction::LocalGet(len));
        cg.emit(Instruction::I32GeU);
        cg.emit(Instruction::BrIf(1));

        cg.emit(Instruction::LocalGet(b_local));
        cg.emit(Instruction::LocalGet(j_tmp));
        cg.emit(Instruction::I32Const(4));
        cg.emit(Instruction::I32Shl);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalSet(eb));

        cg.emit(Instruction::LocalGet(k_heap));
        cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
        cg.block_depth += 1;
        cg.emit(Instruction::LocalGet(ea));
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::LocalGet(eb));
        cg.emit(Instruction::I32Load(mem_i32(16)));
        cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
        cg.emit(Instruction::Else);
        cg.emit(Instruction::LocalGet(ea));
        cg.emit(Instruction::F64Load(mem_f64(16)));
        cg.emit(Instruction::LocalGet(eb));
        cg.emit(Instruction::F64Load(mem_f64(16)));
        cg.emit(Instruction::F64Eq);
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        {
          cg.emit(Instruction::LocalGet(v_heap));
          cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
          cg.block_depth += 1;
          cg.emit(Instruction::LocalGet(ea));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::LocalGet(eb));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
          cg.emit(Instruction::Else);
          cg.emit(Instruction::LocalGet(ea));
          cg.emit(Instruction::F64Load(mem_f64(24)));
          cg.emit(Instruction::LocalGet(eb));
          cg.emit(Instruction::F64Load(mem_f64(24)));
          cg.emit(Instruction::F64Eq);
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
          cg.emit(Instruction::LocalSet(matched));
          cg.emit(Instruction::Br(2));
        }
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.emit(Instruction::LocalGet(j_tmp));
        cg.emit(Instruction::I32Const(1));
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalSet(j_tmp));
        cg.emit(Instruction::Br(0));
      }
      cg.emit(Instruction::End);
      cg.emit(Instruction::End);
      cg.block_depth -= 2;

      cg.emit(Instruction::LocalGet(matched));
      cg.emit(Instruction::I32Eqz);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      cg.emit(Instruction::LocalGet(i_tmp));
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(i_tmp));
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // Nominal Structs (and heterogeneous Tuples)
  for layout in &env.registry.structs {
    cg.emit(Instruction::LocalGet(desc_a));
    cg.emit(Instruction::I32Const(layout.desc_id));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    if env.component.is_resource_desc(layout.desc_id) {
      cg.emit(Instruction::LocalGet(a_local));
      cg.emit(Instruction::LocalGet(b_local));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
      continue;
    }
    for (i, field) in layout.fields.iter().enumerate() {
      let offset = layout.field_offset(i);
      let fa = cg.alloc_local(field.val_type);
      cg.emit(Instruction::LocalGet(a_local));
      cg.emit_load_slot(offset, field.val_type);
      cg.emit(Instruction::LocalSet(fa));

      let fb = cg.alloc_local(field.val_type);
      cg.emit(Instruction::LocalGet(b_local));
      cg.emit_load_slot(offset, field.val_type);
      cg.emit(Instruction::LocalSet(fb));

      if field.ownership.is_heap_managed() && field.val_type == ValType::I32 {
        cg.emit(Instruction::LocalGet(fa));
        cg.emit(Instruction::LocalGet(fb));
        cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
      } else {
        cg.emit_borrowed_equals(field.ty.as_ref(), fa, fb, 0)?;
      }
      cg.emit(Instruction::I32Eqz);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  // Nominal Enums (Option, Result, recursive ADTs, etc.)
  for layout in &env.registry.enums {
    cg.emit(Instruction::LocalGet(desc_a));
    cg.emit(Instruction::I32Const(layout.desc_id));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    let tag_a = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(a_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(tag_a));
    cg.emit(Instruction::LocalGet(b_local));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::I32Ne);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;

    for (v_idx, variant) in layout.variants.iter().enumerate() {
      if variant.payloads.is_empty() {
        continue;
      }
      cg.emit(Instruction::LocalGet(tag_a));
      cg.emit(Instruction::I32Const(v_idx as i32));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      for (p_idx, &(p_val_ty, p_own)) in variant.payloads.iter().enumerate() {
        let offset = EnumLayout::payload_offset(p_idx);
        let pa = cg.alloc_local(p_val_ty);
        cg.emit(Instruction::LocalGet(a_local));
        cg.emit_load_slot(offset, p_val_ty);
        cg.emit(Instruction::LocalSet(pa));

        let pb = cg.alloc_local(p_val_ty);
        cg.emit(Instruction::LocalGet(b_local));
        cg.emit_load_slot(offset, p_val_ty);
        cg.emit(Instruction::LocalSet(pb));

        if p_own.is_heap_managed() && p_val_ty == ValType::I32 {
          cg.emit(Instruction::LocalGet(pa));
          cg.emit(Instruction::LocalGet(pb));
          cg.emit(Instruction::Call(FN_DISPATCH_EQ_BORROW));
        } else {
          cg.emit_borrowed_equals(variant.payload_types[p_idx].as_ref(), pa, pb, 0)?;
        }
        cg.emit(Instruction::I32Eqz);
        cg.emit(Instruction::If(BlockType::Empty));
        cg.block_depth += 1;
        cg.emit(Instruction::I32Const(0));
        cg.emit(Instruction::Return);
        cg.emit(Instruction::End);
        cg.block_depth -= 1;
      }
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  cg.emit(Instruction::LocalGet(a_local));
  cg.emit(Instruction::LocalGet(b_local));
  cg.emit(Instruction::I32Eq);
  Ok(cg.finish())
}

/// `$dispatch_hash_borrow(ptr: i32) -> i32`:
/// Deterministic 32-bit structural hash over heap objects (`DESC_STRING`, `DESC_BUFFER`,
/// `DESC_ANON_ENUM`, `DESC_ANY`, nominal `Struct`s, and nominal `Enum`s).
pub(super) fn build_rt_dispatch_hash_borrow(
  env: &CompileEnv<'_>,
  type_sec: &mut TypeSection,
  sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let any_ty = Arc::new(CalcitTypeAnnotation::Any);
  let dummy_fn = PerceusFn {
    params: vec![PerceusParam {
      sym: Arc::from("ptr"),
      idx: 0,
      ty: any_ty,
      ownership: RcOwnershipClass::HeapManaged,
      param_ownership: calcit_core::perceus_rc::ParamOwnership::Owned,
    }],
    rest_param: None,
    return_ty: Arc::new(CalcitTypeAnnotation::Bool),
    body: Vec::new(),
    export_kind: TypedExportKind::Normal,
    stats: Default::default(),
  };
  let mut cg = FnCodegen::new("$dispatch_hash_borrow", &dummy_fn, false, env, type_sec, sig_cache);
  let ptr = 0u32;

  cg.emit(Instruction::LocalGet(ptr));
  cg.emit(Instruction::I32Eqz);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  cg.emit(Instruction::I32Const(0));
  cg.emit(Instruction::Return);
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  let desc = cg.alloc_local(ValType::I32);
  cg.emit(Instruction::LocalGet(ptr));
  cg.emit(Instruction::I32Load(mem_i32(4)));
  cg.emit(Instruction::I32Const(0xFFFF));
  cg.emit(Instruction::I32And);
  cg.emit(Instruction::LocalSet(desc));

  // String & Buffer byte FNV-1a
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_STRING));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_BUFFER));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let h = cg.alloc_local(ValType::I32);
    let len = cg.alloc_local(ValType::I32);
    let idx = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(desc));
    cg.emit(Instruction::I32Const(0x811C_9DC5u32 as i32));
    cg.emit(Instruction::I32Xor);
    cg.emit(Instruction::LocalSet(h));
    cg.emit(Instruction::LocalGet(ptr));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalSet(len));
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(idx));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      cg.emit(Instruction::LocalGet(h));
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::I32Load8U(mem_u8(12)));
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::I32Const(0x0100_0193));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::LocalSet(h));

      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(idx));
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::LocalGet(h));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // AnonymousEnum
  if env.registry.uses_anon_enum {
    let number_any_tag = env.registry.any_type_ids.get("number").copied().unwrap_or(-1);
    cg.emit(Instruction::LocalGet(desc));
    cg.emit(Instruction::I32Const(DESC_ANON_ENUM));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    {
      let h = cg.alloc_local(ValType::I32);
      let arity = cg.alloc_local(ValType::I32);
      let idx = cg.alloc_local(ValType::I32);
      let slot = cg.alloc_local(ValType::I32);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::I32Load(mem_i32(8)));
      cg.emit(Instruction::I32Const(0x9E37_79B9u32 as i32));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::I32Load(mem_i32(12)));
      cg.emit(Instruction::LocalTee(arity));
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::LocalSet(h));
      cg.emit(Instruction::I32Const(0));
      cg.emit(Instruction::LocalSet(idx));

      cg.emit(Instruction::Block(BlockType::Empty));
      cg.emit(Instruction::Loop(BlockType::Empty));
      cg.block_depth += 2;
      {
        cg.emit(Instruction::LocalGet(idx));
        cg.emit(Instruction::LocalGet(arity));
        cg.emit(Instruction::I32GeU);
        cg.emit(Instruction::BrIf(1));

        cg.emit(Instruction::LocalGet(ptr));
        cg.emit(Instruction::LocalGet(idx));
        cg.emit(Instruction::I32Const(4));
        cg.emit(Instruction::I32Shl);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalTee(slot));
        cg.emit(Instruction::I32Load(mem_i32(20)));
        cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
        cg.block_depth += 1;
        {
          cg.emit(Instruction::LocalGet(slot));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
        }
        cg.emit(Instruction::Else);
        {
          cg.emit(Instruction::LocalGet(slot));
          cg.emit(Instruction::I32Load(mem_i32(16)));
          cg.emit(Instruction::I32Const(number_any_tag));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
          cg.block_depth += 1;
          let fv = cg.alloc_local(ValType::F64);
          cg.emit(Instruction::LocalGet(slot));
          cg.emit(Instruction::F64Load(mem_f64(24)));
          cg.emit(Instruction::LocalSet(fv));
          cg.emit_hash_f64_local(fv);
          cg.emit(Instruction::Else);
          cg.emit(Instruction::LocalGet(slot));
          cg.emit(Instruction::I32Load(mem_i32(24)));
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
        }
        cg.emit(Instruction::End);
        cg.block_depth -= 1;

        cg.emit(Instruction::LocalGet(h));
        cg.emit(Instruction::I32Const(31));
        cg.emit(Instruction::I32Mul);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalSet(h));

        cg.emit(Instruction::LocalGet(idx));
        cg.emit(Instruction::I32Const(1));
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalSet(idx));
        cg.emit(Instruction::Br(0));
      }
      cg.emit(Instruction::End);
      cg.emit(Instruction::End);
      cg.block_depth -= 2;
      cg.emit(Instruction::LocalGet(h));
      cg.emit(Instruction::Return);
    }
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  // List / Set / Map inside `$dispatch_hash_borrow`
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_LIST_SCALAR));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_LIST_HEAP));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let h = cg.alloc_local(ValType::I32);
    let len = cg.alloc_local(ValType::I32);
    let idx = cg.alloc_local(ValType::I32);
    let fv = cg.alloc_local(ValType::F64);
    cg.emit(Instruction::LocalGet(ptr));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(len));
    cg.emit(Instruction::I32Const(0x27D4_EB2D));
    cg.emit(Instruction::I32Xor);
    cg.emit(Instruction::LocalSet(h));
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(idx));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      cg.emit(Instruction::LocalGet(desc));
      cg.emit(Instruction::I32Const(DESC_LIST_HEAP));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
      cg.block_depth += 1;
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(3));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::I32Load(mem_i32(16)));
      cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
      cg.emit(Instruction::Else);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(3));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::F64Load(mem_f64(16)));
      cg.emit(Instruction::LocalSet(fv));
      cg.emit_hash_f64_local(fv);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      cg.emit(Instruction::LocalGet(h));
      cg.emit(Instruction::I32Const(31));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(h));

      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(idx));
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::LocalGet(h));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_SET_SCALAR));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_SET_HEAP));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::I32Or);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let acc = cg.alloc_local(ValType::I32);
    let len = cg.alloc_local(ValType::I32);
    let idx = cg.alloc_local(ValType::I32);
    let eh = cg.alloc_local(ValType::I32);
    let fv = cg.alloc_local(ValType::F64);
    cg.emit(Instruction::LocalGet(ptr));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(len));
    cg.emit(Instruction::I32Const(0x9E37_79B9u32 as i32));
    cg.emit(Instruction::I32Mul);
    cg.emit(Instruction::LocalSet(acc));
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(idx));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      cg.emit(Instruction::LocalGet(desc));
      cg.emit(Instruction::I32Const(DESC_SET_HEAP));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
      cg.block_depth += 1;
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(3));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::I32Load(mem_i32(16)));
      cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
      cg.emit(Instruction::Else);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(3));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::F64Load(mem_f64(16)));
      cg.emit(Instruction::LocalSet(fv));
      cg.emit_hash_f64_local(fv);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;

      cg.emit(Instruction::I32Const(0x85EB_CA6Bu32 as i32));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::LocalTee(eh));
      cg.emit(Instruction::LocalGet(eh));
      cg.emit(Instruction::I32Const(15));
      cg.emit(Instruction::I32ShrU);
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::LocalGet(acc));
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(acc));

      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(idx));
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::LocalGet(acc));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_MAP_SS));
  cg.emit(Instruction::I32GeU);
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_MAP_HH));
  cg.emit(Instruction::I32LeU);
  cg.emit(Instruction::I32And);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let acc = cg.alloc_local(ValType::I32);
    let len = cg.alloc_local(ValType::I32);
    let idx = cg.alloc_local(ValType::I32);
    let entry = cg.alloc_local(ValType::I32);
    let kh = cg.alloc_local(ValType::I32);
    let fv = cg.alloc_local(ValType::F64);
    cg.emit(Instruction::LocalGet(ptr));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(len));
    cg.emit(Instruction::I32Const(0x5A82_7999));
    cg.emit(Instruction::I32Mul);
    cg.emit(Instruction::LocalSet(acc));
    cg.emit(Instruction::I32Const(0));
    cg.emit(Instruction::LocalSet(idx));
    cg.emit(Instruction::Block(BlockType::Empty));
    cg.emit(Instruction::Loop(BlockType::Empty));
    cg.block_depth += 2;
    {
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::LocalGet(len));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::BrIf(1));

      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(4));
      cg.emit(Instruction::I32Shl);
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(entry));

      cg.emit(Instruction::LocalGet(desc));
      cg.emit(Instruction::I32Const(DESC_MAP_HS));
      cg.emit(Instruction::I32GeU);
      cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
      cg.block_depth += 1;
      cg.emit(Instruction::LocalGet(entry));
      cg.emit(Instruction::I32Load(mem_i32(16)));
      cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
      cg.emit(Instruction::Else);
      cg.emit(Instruction::LocalGet(entry));
      cg.emit(Instruction::F64Load(mem_f64(16)));
      cg.emit(Instruction::LocalSet(fv));
      cg.emit_hash_f64_local(fv);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
      cg.emit(Instruction::I32Const(0xCC9E_2D51u32 as i32));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::LocalSet(kh));

      cg.emit(Instruction::LocalGet(desc));
      cg.emit(Instruction::I32Const(DESC_MAP_SH));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::LocalGet(desc));
      cg.emit(Instruction::I32Const(DESC_MAP_HH));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::I32Or);
      cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
      cg.block_depth += 1;
      cg.emit(Instruction::LocalGet(entry));
      cg.emit(Instruction::I32Load(mem_i32(24)));
      cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
      cg.emit(Instruction::Else);
      cg.emit(Instruction::LocalGet(entry));
      cg.emit(Instruction::F64Load(mem_f64(24)));
      cg.emit(Instruction::LocalSet(fv));
      cg.emit_hash_f64_local(fv);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
      cg.emit(Instruction::I32Const(0x1B87_3593));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::LocalGet(kh));
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::LocalGet(acc));
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(acc));

      cg.emit(Instruction::LocalGet(idx));
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::I32Add);
      cg.emit(Instruction::LocalSet(idx));
      cg.emit(Instruction::Br(0));
    }
    cg.emit(Instruction::End);
    cg.emit(Instruction::End);
    cg.block_depth -= 2;
    cg.emit(Instruction::LocalGet(acc));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  // Nominal Structs (and heterogeneous Tuples)
  for layout in &env.registry.structs {
    cg.emit(Instruction::LocalGet(desc));
    cg.emit(Instruction::I32Const(layout.desc_id));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    let h = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::I32Const(fnv1a_hash_str(&layout.base_key)));
    cg.emit(Instruction::LocalSet(h));
    if env.component.is_resource_desc(layout.desc_id) {
      cg.emit(Instruction::LocalGet(h));
      cg.emit(Instruction::I32Const(0x0100_0193));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
      continue;
    }
    for (i, field) in layout.fields.iter().enumerate() {
      let f_tmp = cg.alloc_local(field.val_type);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit_load_slot(layout.field_offset(i), field.val_type);
      cg.emit(Instruction::LocalSet(f_tmp));
      if field.ownership.is_heap_managed() && field.val_type == ValType::I32 {
        cg.emit(Instruction::LocalGet(f_tmp));
        cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
      } else {
        cg.emit_borrowed_hash(field.ty.as_ref(), f_tmp, 0)?;
      }
      cg.emit(Instruction::LocalGet(h));
      cg.emit(Instruction::I32Const(0x0100_0193));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::LocalSet(h));
    }
    cg.emit(Instruction::LocalGet(h));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  // Nominal Enums
  for layout in &env.registry.enums {
    cg.emit(Instruction::LocalGet(desc));
    cg.emit(Instruction::I32Const(layout.desc_id));
    cg.emit(Instruction::I32Eq);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    let h = cg.alloc_local(ValType::I32);
    let tag_v = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(ptr));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalTee(tag_v));
    cg.emit(Instruction::I32Const(0x9E37_79B9u32 as i32));
    cg.emit(Instruction::I32Mul);
    cg.emit(Instruction::I32Const(fnv1a_hash_str(&layout.base_key)));
    cg.emit(Instruction::I32Xor);
    cg.emit(Instruction::LocalSet(h));

    for (v_idx, variant) in layout.variants.iter().enumerate() {
      if variant.payloads.is_empty() {
        continue;
      }
      cg.emit(Instruction::LocalGet(tag_v));
      cg.emit(Instruction::I32Const(v_idx as i32));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      for (p_idx, &(p_val_ty, p_own)) in variant.payloads.iter().enumerate() {
        let p_tmp = cg.alloc_local(p_val_ty);
        cg.emit(Instruction::LocalGet(ptr));
        cg.emit_load_slot(EnumLayout::payload_offset(p_idx), p_val_ty);
        cg.emit(Instruction::LocalSet(p_tmp));
        if let CalcitTypeAnnotation::Nullable(inner, _) = variant.payload_types[p_idx].as_ref() {
          let opt_ty = CalcitTypeAnnotation::TypeRef(Arc::from("calcit.core/Option"), Arc::new(vec![inner.clone()]));
          let none_idx = env
            .registry
            .lookup_enum_spec(None, &opt_ty, None)
            .and_then(|ol| ol.resolve_variant_index(&EdnTag::new("none"), None))
            .unwrap_or(0) as i32;
          cg.emit(Instruction::LocalGet(p_tmp));
          cg.emit(Instruction::I32Load(mem_i32(8)));
          cg.emit(Instruction::I32Const(none_idx));
          cg.emit(Instruction::I32Eq);
          cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
          cg.block_depth += 1;
          let zero_tmp = cg.alloc_local(ValType::I32);
          cg.emit(Instruction::I32Const(0));
          cg.emit(Instruction::LocalSet(zero_tmp));
          cg.emit_borrowed_hash(&CalcitTypeAnnotation::Nil, zero_tmp, 0)?;
          cg.emit(Instruction::Else);
          cg.emit(Instruction::LocalGet(p_tmp));
          cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
          cg.emit(Instruction::End);
          cg.block_depth -= 1;
        } else if p_own.is_heap_managed() && p_val_ty == ValType::I32 {
          cg.emit(Instruction::LocalGet(p_tmp));
          cg.emit(Instruction::Call(FN_DISPATCH_HASH_BORROW));
        } else {
          cg.emit_borrowed_hash(variant.payload_types[p_idx].as_ref(), p_tmp, 0)?;
        }
        cg.emit(Instruction::LocalGet(h));
        cg.emit(Instruction::I32Const(0x0100_0193));
        cg.emit(Instruction::I32Mul);
        cg.emit(Instruction::I32Xor);
        cg.emit(Instruction::LocalSet(h));
      }
      cg.emit(Instruction::LocalGet(h));
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }
    cg.emit(Instruction::LocalGet(h));
    cg.emit(Instruction::Return);
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }

  // Existential `Any` boxes (`DESC_ANY`): hash `type_tag_id` mixed with payload hash.
  cg.emit(Instruction::LocalGet(desc));
  cg.emit(Instruction::I32Const(DESC_ANY));
  cg.emit(Instruction::I32Eq);
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    let tag_id_local = cg.alloc_local(ValType::I32);
    cg.emit(Instruction::LocalGet(ptr));
    cg.emit(Instruction::I32Load(mem_i32(8)));
    cg.emit(Instruction::LocalSet(tag_id_local));
    for (&tag_id, concrete_ty) in &env.registry.boxed_any_types {
      cg.emit(Instruction::LocalGet(tag_id_local));
      cg.emit(Instruction::I32Const(tag_id));
      cg.emit(Instruction::I32Eq);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      let v_ty = wasm_val_type(concrete_ty.as_ref());
      let pv = cg.alloc_local(v_ty);
      cg.emit(Instruction::LocalGet(ptr));
      cg.emit_load_slot(16, v_ty);
      cg.emit(Instruction::LocalSet(pv));
      cg.emit_borrowed_hash(concrete_ty.as_ref(), pv, 0)?;
      cg.emit(Instruction::LocalGet(tag_id_local));
      cg.emit(Instruction::I32Const(0x9E37_79B9u32 as i32));
      cg.emit(Instruction::I32Mul);
      cg.emit(Instruction::I32Xor);
      cg.emit(Instruction::Return);
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }
    cg.emit(Instruction::LocalGet(tag_id_local));
    cg.emit(Instruction::Return);
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  cg.emit(Instruction::LocalGet(ptr));
  Ok(cg.finish())
}

/// Pure-WASM IEEE-754 `sin(x)` (`is_cos == false`) / `cos(x)` (`is_cos == true`).
/// Range-reduces `x` to `[-pi/2, pi/2]` and evaluates an 18th-order Taylor polynomial.
pub(super) fn build_rt_trig_f64(is_cos: bool) -> Function {
  // Param 0: x (f64)
  // Locals 1..=7 (f64): r, r2, term, acc, sign, k, scratch
  // Locals 8..=9 (i32): step, quad
  let mut f = Function::new([(7, ValType::F64), (2, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Ne);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Abs);
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  f.instruction(&Instruction::F64Eq);
  f.instruction(&Instruction::I32Or);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::F64Const(Ieee64::from(f64::NAN)));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  const INV_PIO2: f64 = std::f64::consts::FRAC_2_PI;
  const PIO2_1: f64 = f64::from_bits(0x3FF9_21FB_5400_0000);
  const PIO2_2: f64 = f64::from_bits(0x3E11_0B46_1100_0000);
  const PIO2_3: f64 = f64::from_bits(0x3C44_C4C6_6200_0000);
  const PIO2_4: f64 = f64::from_bits(0x3A71_701B_839A_2520);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::F64Const(Ieee64::from(INV_PIO2)));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::F64Nearest);
  f.instruction(&Instruction::LocalSet(6)); // k

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::F64Const(Ieee64::from(PIO2_1)));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::F64Sub);
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::F64Const(Ieee64::from(PIO2_2)));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::F64Sub);
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::F64Const(Ieee64::from(PIO2_3)));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::F64Sub);
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::F64Const(Ieee64::from(PIO2_4)));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::F64Sub);
  f.instruction(&Instruction::LocalTee(1)); // r
  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::LocalSet(2)); // r2

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I64TruncSatF64S);
  f.instruction(&Instruction::I32WrapI64);
  if is_cos {
    f.instruction(&Instruction::I32Const(1));
    f.instruction(&Instruction::I32Add);
  }
  f.instruction(&Instruction::I32Const(3));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(9));

  f.instruction(&Instruction::F64Const(Ieee64::from(-1.0)));
  f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
  f.instruction(&Instruction::LocalGet(9));
  f.instruction(&Instruction::I32Const(2));
  f.instruction(&Instruction::I32GeU);
  f.instruction(&Instruction::Select);
  f.instruction(&Instruction::LocalSet(5));

  f.instruction(&Instruction::LocalGet(9));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Result(ValType::F64)));
  {
    // Horner evaluation of sin(r) = r * (1 + r^2 * (-1/3! + r^2 * (1/5! - ... + r^2 * (1/17!))))
    const SIN_COEFFS: [f64; 8] = [
      1.0 / 355_687_428_096_000.0,
      -1.0 / 1_307_674_368_000.0,
      1.0 / 6_227_020_800.0,
      -1.0 / 39_916_800.0,
      1.0 / 362_880.0,
      -1.0 / 5_040.0,
      1.0 / 120.0,
      -1.0 / 6.0,
    ];
    f.instruction(&Instruction::F64Const(Ieee64::from(SIN_COEFFS[0])));
    for &c in &SIN_COEFFS[1..] {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::F64Mul);
      f.instruction(&Instruction::F64Const(Ieee64::from(c)));
      f.instruction(&Instruction::F64Add);
    }
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
    f.instruction(&Instruction::F64Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::F64Mul);
  }
  f.instruction(&Instruction::Else);
  {
    // Horner evaluation of cos(r) = 1 + r^2 * (-1/2! + r^2 * (1/4! - ... + r^2 * (1/16!)))
    const COS_COEFFS: [f64; 8] = [
      1.0 / 20_922_789_888_000.0,
      -1.0 / 87_178_291_200.0,
      1.0 / 479_001_600.0,
      -1.0 / 3_628_800.0,
      1.0 / 40_320.0,
      -1.0 / 720.0,
      1.0 / 24.0,
      -0.5,
    ];
    f.instruction(&Instruction::F64Const(Ieee64::from(COS_COEFFS[0])));
    for &c in &COS_COEFFS[1..] {
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::F64Mul);
      f.instruction(&Instruction::F64Const(Ieee64::from(c)));
      f.instruction(&Instruction::F64Add);
    }
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::F64Mul);
    f.instruction(&Instruction::F64Const(Ieee64::from(1.0)));
    f.instruction(&Instruction::F64Add);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::F64Mul);
  f.instruction(&Instruction::End);
  f
}

pub(super) fn build_dyn_vtable_trampoline(
  tramp: &DynVtableTrampoline,
  env: &CompileEnv<'_>,
  type_sec: &mut TypeSection,
  sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let target_opt = env
    .registry
    .lookup_impl_method_target(&tramp.concrete_ty, Some(&tramp.declaring_trait_key), &tramp.method_name)
    .or_else(|| {
      (tramp.declaring_trait_key != tramp.trait_key)
        .then(|| {
          env
            .registry
            .lookup_impl_method_target(&tramp.concrete_ty, Some(&tramp.trait_key), &tramp.method_name)
        })
        .flatten()
    });
  if target_opt.is_none() {
    let decl = tramp.declaring_trait_key.as_str();
    let method = tramp.method_name.as_str();
    if matches!(
      (decl, method),
      ("calcit.core/Hash", "hash")
        | ("calcit.core/Debug", "debug")
        | ("calcit.core/ToString", "to-string")
        | ("calcit.core/Countable", "count")
    ) {
      let is_hash = method == "hash";
      let is_count = method == "count";
      let ret_ty = if is_hash || is_count {
        Arc::new(CalcitTypeAnnotation::Number)
      } else {
        Arc::new(CalcitTypeAnnotation::String)
      };
      let dummy_fn = PerceusFn {
        params: vec![PerceusParam {
          sym: Arc::from("dyn_self"),
          idx: 0,
          ty: Arc::new(CalcitTypeAnnotation::Dynamic),
          ownership: RcOwnershipClass::HeapManaged,
          param_ownership: calcit_core::perceus_rc::ParamOwnership::Owned,
        }],
        rest_param: None,
        return_ty: ret_ty,
        body: Vec::new(),
        export_kind: TypedExportKind::Normal,
        stats: Default::default(),
      };
      let owner_label = format!("{}::{}", tramp.declaring_trait_key, tramp.method_name);
      let mut cg = FnCodegen::new(&owner_label, &dummy_fn, false, env, type_sec, sig_cache);
      let inner_vt = wasm_val_type(tramp.concrete_ty.as_ref());
      let inner_is_heap = classify_ownership(tramp.concrete_ty.as_ref()).is_heap_managed() && inner_vt == ValType::I32;
      let inner_local = cg.alloc_local(inner_vt);
      cg.emit(Instruction::LocalGet(0));
      cg.emit_load_slot(16, inner_vt);
      cg.emit(Instruction::LocalSet(inner_local));
      if is_hash {
        cg.emit_borrowed_hash(tramp.concrete_ty.as_ref(), inner_local, 0)?;
        let h_local = cg.alloc_local(ValType::I32);
        cg.emit(Instruction::LocalSet(h_local));
        cg.emit(Instruction::LocalGet(0));
        cg.emit(Instruction::Call(FN_RC_DROP));
        cg.emit(Instruction::LocalGet(h_local));
        cg.emit(Instruction::F64ConvertI32U);
      } else if is_count {
        match tramp.concrete_ty.as_ref() {
          CalcitTypeAnnotation::String => {
            cg.emit(Instruction::LocalGet(inner_local));
            cg.emit(Instruction::Call(FN_RC_DUP));
            cg.emit(Instruction::LocalGet(0));
            cg.emit(Instruction::Call(FN_RC_DROP));
            cg.emit(Instruction::LocalGet(inner_local));
            cg.emit(Instruction::Call(FN_STR_CHAR_COUNT));
          }
          CalcitTypeAnnotation::List(_)
          | CalcitTypeAnnotation::Map(_, _)
          | CalcitTypeAnnotation::Set(_)
          | CalcitTypeAnnotation::Buffer => {
            let len_local = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::LocalGet(inner_local));
            cg.emit(Instruction::I32Load(mem_i32(8)));
            cg.emit(Instruction::LocalSet(len_local));
            cg.emit(Instruction::LocalGet(0));
            cg.emit(Instruction::Call(FN_RC_DROP));
            cg.emit(Instruction::LocalGet(len_local));
            cg.emit(Instruction::F64ConvertI32U);
          }
          CalcitTypeAnnotation::BufList => {
            let len_local = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::LocalGet(inner_local));
            cg.emit(Instruction::I32Load(mem_i32(8)));
            cg.emit(Instruction::I32Load(mem_i32(8)));
            cg.emit(Instruction::LocalSet(len_local));
            cg.emit(Instruction::LocalGet(0));
            cg.emit(Instruction::Call(FN_RC_DROP));
            cg.emit(Instruction::LocalGet(len_local));
            cg.emit(Instruction::F64ConvertI32U);
          }
          _ if env.registry.lookup_enum_spec(None, tramp.concrete_ty.as_ref(), None).is_some() => {
            let layout = env
              .registry
              .lookup_enum_spec(None, tramp.concrete_ty.as_ref(), None)
              .expect("enum spec checked");
            let tag_local = cg.alloc_local(ValType::I32);
            let count_local = cg.alloc_local(ValType::I32);
            cg.emit(Instruction::LocalGet(inner_local));
            cg.emit(Instruction::I32Load(mem_i32(8)));
            cg.emit(Instruction::LocalSet(tag_local));
            cg.emit(Instruction::I32Const(1));
            cg.emit(Instruction::LocalSet(count_local));
            for (v_idx, v) in layout.variants.iter().enumerate() {
              let arity = (1 + v.payload_types.len()) as i32;
              if arity != 1 {
                cg.emit(Instruction::LocalGet(tag_local));
                cg.emit(Instruction::I32Const(v_idx as i32));
                cg.emit(Instruction::I32Eq);
                cg.emit(Instruction::If(BlockType::Empty));
                cg.emit(Instruction::I32Const(arity));
                cg.emit(Instruction::LocalSet(count_local));
                cg.emit(Instruction::End);
              }
            }
            cg.emit(Instruction::LocalGet(0));
            cg.emit(Instruction::Call(FN_RC_DROP));
            cg.emit(Instruction::LocalGet(count_local));
            cg.emit(Instruction::F64ConvertI32U);
          }
          _ => {
            return Err(PerceusCodegenError::new(
              owner_label,
              format!("missing trait implementation method for concrete type `{}`", tramp.concrete_key),
            ));
          }
        }
      } else {
        if inner_is_heap {
          cg.emit(Instruction::LocalGet(inner_local));
          cg.emit(Instruction::Call(FN_RC_DUP));
        }
        cg.emit(Instruction::LocalGet(0));
        cg.emit(Instruction::Call(FN_RC_DROP));
        let include_colon = method != "to-string";
        let out_str = cg.emit_local_to_str(inner_local, tramp.concrete_ty.as_ref(), include_colon, true)?;
        cg.emit(Instruction::LocalGet(out_str));
      }
      return Ok(cg.finish());
    }
  }
  let target = target_opt.ok_or_else(|| {
    PerceusCodegenError::new(
      format!("{}::{}", tramp.declaring_trait_key, tramp.method_name),
      format!("missing trait implementation method for concrete type `{}`", tramp.concrete_key),
    )
  })?;
  let info = env.resolve_impl_target(target).ok_or_else(|| {
    PerceusCodegenError::new(
      format!("{}::{}", tramp.trait_key, tramp.method_name),
      format!("unresolved function info for concrete type `{}`", tramp.concrete_key),
    )
  })?;

  let tramp_param_count = info.param_types.len() as u32;
  let inner_val_ty = info.param_types.first().copied().unwrap_or(ValType::I32);
  let inner_is_heap = classify_ownership(tramp.concrete_ty.as_ref()).is_heap_managed() && inner_val_ty == ValType::I32;

  // Param 0: dyn_ptr (i32)
  // Params 1..tramp_param_count: method arguments
  // Local tramp_param_count: inner_tmp (inner_val_ty)
  let inner_local = tramp_param_count;
  let mut f = Function::new([(1, inner_val_ty)]);

  f.instruction(&Instruction::LocalGet(0));
  match inner_val_ty {
    ValType::F64 => {
      f.instruction(&Instruction::F64Load(mem_f64(16)));
    }
    ValType::I32 => {
      f.instruction(&Instruction::I32Load(mem_i32(16)));
    }
    _ => unreachable!(),
  }
  f.instruction(&Instruction::LocalSet(inner_local));

  if inner_is_heap {
    f.instruction(&Instruction::LocalGet(inner_local));
    f.instruction(&Instruction::Call(env.import_offset + FN_RC_DUP));
  }
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::Call(env.import_offset + FN_RC_DROP));

  f.instruction(&Instruction::LocalGet(inner_local));
  for p in 1..tramp_param_count {
    f.instruction(&Instruction::LocalGet(p));
  }
  f.instruction(&Instruction::Call(info.func_idx));
  f.instruction(&Instruction::End);
  Ok(f)
}

pub(super) fn build_global_refs_init_fn(
  env: &CompileEnv<'_>,
  type_sec: &mut TypeSection,
  sig_cache: &mut HashMap<(Vec<ValType>, Vec<ValType>), u32>,
) -> Result<Function, PerceusCodegenError> {
  let dummy_fn = PerceusFn {
    params: Vec::new(),
    rest_param: None,
    return_ty: Arc::new(CalcitTypeAnnotation::Unit),
    body: Vec::new(),
    export_kind: TypedExportKind::Normal,
    stats: Default::default(),
  };
  let mut cg = FnCodegen::new("$__perceus_init_globals", &dummy_fn, false, env, type_sec, sig_cache);
  // Prevent re-entry if one defref initializer reads an earlier defref.
  cg.emit(Instruction::GlobalGet(GLOBAL_REFS_INITED));
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  cg.emit(Instruction::Return);
  cg.emit(Instruction::End);
  cg.block_depth -= 1;

  cg.emit(Instruction::I32Const(1));
  cg.emit(Instruction::GlobalSet(GLOBAL_REFS_INITED));

  for entry in &env.registry.global_refs {
    let cell_addr = env.registry.global_ref_base + entry.cell_offset;
    let desc_id = if entry.is_heap { DESC_REF_HEAP } else { DESC_REF_SCALAR };
    let kind_and_size = (MIN_ALLOC_BYTES << 16) | (desc_id & 0xFFFF);
    let _ = (&entry.ns, &entry.def_name, &entry.value_ty);

    cg.emit_expr(&entry.init)?;
    let val_tmp = cg.alloc_local(entry.val_wasm_ty);
    cg.emit(Instruction::LocalSet(val_tmp));

    cg.emit(Instruction::I32Const(cell_addr));
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::I32Store(mem_i32(0)));

    cg.emit(Instruction::I32Const(cell_addr));
    cg.emit(Instruction::I32Const(kind_and_size));
    cg.emit(Instruction::I32Store(mem_i32(4)));

    cg.emit(Instruction::I32Const(cell_addr));
    cg.emit(Instruction::LocalGet(val_tmp));
    cg.emit_store_slot(8, entry.val_wasm_ty);
  }
  Ok(cg.finish())
}

pub(super) fn build_global_refs_drop_fn(registry: &TypeRegistry, import_offset: u32) -> Function {
  let mut f = Function::new([(1, ValType::I32)]);
  f.instruction(&Instruction::GlobalGet(GLOBAL_REFS_INITED));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

  for entry in &registry.global_refs {
    if !entry.is_heap {
      continue;
    }
    let cell_addr = registry.global_ref_base + entry.cell_offset;
    f.instruction(&Instruction::I32Const(cell_addr));
    f.instruction(&Instruction::I32Load(mem_i32(8)));
    f.instruction(&Instruction::LocalSet(0));

    f.instruction(&Instruction::I32Const(cell_addr));
    f.instruction(&Instruction::I32Const(0));
    f.instruction(&Instruction::I32Store(mem_i32(8)));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Call(import_offset + FN_RC_DROP));
  }

  f.instruction(&Instruction::I32Const(0));
  f.instruction(&Instruction::GlobalSet(GLOBAL_REFS_INITED));
  f.instruction(&Instruction::End);
  f
}
