//! Segregated free-list allocator and Perceus reference-counting runtime builders.

use super::*;

/// `$alloc(bytes: i32) -> i32`:
/// Aligns `bytes` to 8 bytes (min 16):
/// - Small blocks (`16..=1016` bytes): pops from the exact 8-byte size-class free list
///   or bump-allocates directly.
/// - Large blocks (`>= 1024` bytes, full `u32` capacity): searches/splits the
///   address-ordered coalescing large-block free list, or bump-allocates an 8-byte
///   prefix `[usable_bytes: u32, 0: u32]` immediately before the 8-byte aligned `ptr`.
///
/// Initializes `rc = 1` and increments `$live_allocs` and `$total_allocs`.
pub(in crate::perceus_codegen) fn build_rt_alloc() -> Function {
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
pub(in crate::perceus_codegen) fn build_rt_free() -> Function {
  // Param 0: ptr (i32)
  // Local 1: bucket (i32)
  // Local 2: head_or_prev (i32)
  // Local 3: raw_ptr (i32)
  // Local 4: cur_raw (i32)
  // Local 5: usable (i32)
  let mut f = Function::new([(5, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  f.instruction(&Instruction::Return);
  f.instruction(&Instruction::End);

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
pub(in crate::perceus_codegen) fn build_rt_rc_dup() -> Function {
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
pub(in crate::perceus_codegen) fn build_rt_rc_drop_children(
  registry: &TypeRegistry,
  resource_drop_hooks: &[(i32, u32)],
  import_offset: u32,
) -> Function {
  let rc_drop_idx = import_offset + FN_RC_DROP;
  let needs_list_drop = registry.uses_heap_list;
  let needs_hamt_drop = registry.uses_heap_set || registry.uses_heap_map;
  let needs_ref_drop = registry.uses_heap_ref || registry.uses_buf_list;
  let needs_anon_enum_drop = registry.uses_anon_enum;
  let needs_existential_drop = registry.uses_any_box || registry.uses_dyn_box;
  let needs_cirru_quote_drop = registry.uses_cirru_quote;
  let has_any_drop = !resource_drop_hooks.is_empty()
    || needs_ref_drop
    || needs_anon_enum_drop
    || needs_existential_drop
    || needs_list_drop
    || needs_hamt_drop
    || needs_cirru_quote_drop
    || registry.closures.iter().any(|l| l.has_heap_captures())
    || registry.structs.iter().any(|l| l.has_heap_fields())
    || registry.enums.iter().any(|l| l.has_heap_payloads());
  if !has_any_drop {
    let mut f = Function::new([]);
    f.instruction(&Instruction::End);
    return f;
  }

  // Param 0: ptr (i32)
  // Local 1: desc_id (i32)
  // Local 2: idx_or_variant (i32)
  // Local 3: len_or_data_cnt (i32)
  // Local 4: entry_addr_or_cbase (i32)
  // Local 5: outer_desc_or_node_cnt (i32)
  // Local 6: entry_bytes (i32)
  let mut f = Function::new([(6, ValType::I32)]);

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

        emit_fn_inc_i32(&mut f, 2);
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

  if needs_list_drop {
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
    f.instruction(&Instruction::I32Eq);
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

        emit_fn_inc_i32(&mut f, 2);
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  if needs_hamt_drop {
    // Outer `Set` / `Map` roots (`DESC_SET_SCALAR..=DESC_MAP_HH` = `4..=9`): drop `root_ptr` at `+12`.
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_SET_SCALAR));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_MAP_HH));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::Call(rc_drop_idx));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    // HAMT Bitmap Nodes (`DESC_HAMT_SET_SCALAR..=DESC_HAMT_MAP_HH` = `20..=25`):
    // drop inline heap keys/values (`0..popcnt(data_map)`) and all child sub-node pointers (`0..popcnt(node_map)`).
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_HAMT_SET_SCALAR));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_HAMT_MAP_HH));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      // outer_desc = desc_id - 16
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(HAMT_BITMAP_DESC_OFFSET));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalTee(5));
      f.instruction(&Instruction::I32Const(DESC_MAP_SS));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
      f.instruction(&Instruction::I32Const(24));
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::LocalSet(6)); // entry_bytes

      // data_cnt = popcnt(load_i32(ptr + 8))
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Popcnt);
      f.instruction(&Instruction::LocalSet(3));

      // Drop inline heap keys/values when outer_desc != DESC_SET_SCALAR && outer_desc != DESC_MAP_SS
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(DESC_SET_SCALAR));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(DESC_MAP_SS));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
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
          f.instruction(&Instruction::I32Const(16));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Mul);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(4));

          // Key/elem is heap when outer_desc == DESC_SET_HEAP (5) or >= DESC_MAP_HS (8)
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(DESC_MAP_HS));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Load(mem_i32(0)));
          f.instruction(&Instruction::Call(rc_drop_idx));
          f.instruction(&Instruction::End);

          // Val is heap when outer_desc == DESC_MAP_SH (7) or DESC_MAP_HH (9)
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(DESC_MAP_SH));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(DESC_MAP_HH));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::Call(rc_drop_idx));
          f.instruction(&Instruction::End);

          emit_fn_inc_i32(&mut f, 2);
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);

      // cbase = ptr + 16 + data_cnt * entry_bytes; node_cnt = popcnt(load_i32(ptr + 12))
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::LocalGet(6));
      f.instruction(&Instruction::I32Mul);
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalSet(4));

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(12)));
      f.instruction(&Instruction::I32Popcnt);
      f.instruction(&Instruction::LocalSet(5));

      f.instruction(&Instruction::I32Const(0));
      f.instruction(&Instruction::LocalSet(2));
      f.instruction(&Instruction::Block(BlockType::Empty));
      f.instruction(&Instruction::Loop(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::LocalGet(5));
        f.instruction(&Instruction::I32GeU);
        f.instruction(&Instruction::BrIf(1));

        f.instruction(&Instruction::LocalGet(4));
        f.instruction(&Instruction::LocalGet(2));
        f.instruction(&Instruction::I32Const(2));
        f.instruction(&Instruction::I32Shl);
        f.instruction(&Instruction::I32Add);
        f.instruction(&Instruction::I32Load(mem_i32(0)));
        f.instruction(&Instruction::Call(rc_drop_idx));

        emit_fn_inc_i32(&mut f, 2);
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);

    // HAMT Collision Leaf Nodes (`DESC_HAMT_COLL_SET_SCALAR..=DESC_HAMT_COLL_MAP_HH` = `26..=31`):
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_HAMT_COLL_SET_SCALAR));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_HAMT_COLL_MAP_HH));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::I32And);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(HAMT_COLL_DESC_OFFSET));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::LocalTee(5));
      f.instruction(&Instruction::I32Const(DESC_MAP_SS));
      f.instruction(&Instruction::I32GeU);
      f.instruction(&Instruction::If(BlockType::Result(ValType::I32)));
      f.instruction(&Instruction::I32Const(24));
      f.instruction(&Instruction::Else);
      f.instruction(&Instruction::I32Const(16));
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::LocalSet(6)); // entry_bytes

      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(DESC_SET_SCALAR));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::LocalGet(5));
      f.instruction(&Instruction::I32Const(DESC_MAP_SS));
      f.instruction(&Instruction::I32Ne);
      f.instruction(&Instruction::I32And);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::LocalSet(3)); // count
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
          f.instruction(&Instruction::I32Const(16));
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalGet(2));
          f.instruction(&Instruction::LocalGet(6));
          f.instruction(&Instruction::I32Mul);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::LocalSet(4));

          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(DESC_SET_HEAP));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(DESC_MAP_HS));
          f.instruction(&Instruction::I32GeU);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Load(mem_i32(0)));
          f.instruction(&Instruction::Call(rc_drop_idx));
          f.instruction(&Instruction::End);

          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(DESC_MAP_SH));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::LocalGet(5));
          f.instruction(&Instruction::I32Const(DESC_MAP_HH));
          f.instruction(&Instruction::I32Eq);
          f.instruction(&Instruction::I32Or);
          f.instruction(&Instruction::If(BlockType::Empty));
          f.instruction(&Instruction::LocalGet(4));
          f.instruction(&Instruction::I32Load(mem_i32(8)));
          f.instruction(&Instruction::Call(rc_drop_idx));
          f.instruction(&Instruction::End);

          emit_fn_inc_i32(&mut f, 2);
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }

  if needs_cirru_quote_drop {
    // DESC_CIRRU_QUOTE (19): kind @ 8 (0 = leaf with str_ptr @ 12; 1 = list with count @ 12 and 8-byte child ptrs @ 16..)
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32Const(DESC_CIRRU_QUOTE));
    f.instruction(&Instruction::I32Eq);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Load(mem_i32(8)));
      f.instruction(&Instruction::I32Eqz);
      f.instruction(&Instruction::If(BlockType::Empty));
      {
        f.instruction(&Instruction::LocalGet(0));
        f.instruction(&Instruction::I32Load(mem_i32(12)));
        f.instruction(&Instruction::Call(rc_drop_idx));
      }
      f.instruction(&Instruction::Else);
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
          f.instruction(&Instruction::I32Const(3));
          f.instruction(&Instruction::I32Shl);
          f.instruction(&Instruction::I32Add);
          f.instruction(&Instruction::I32Load(mem_i32(16)));
          f.instruction(&Instruction::Call(rc_drop_idx));

          emit_fn_inc_i32(&mut f, 2);
          f.instruction(&Instruction::Br(0));
        }
        f.instruction(&Instruction::End);
        f.instruction(&Instruction::End);
      }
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
pub(in crate::perceus_codegen) fn build_rt_rc_drop() -> Function {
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
pub(in crate::perceus_codegen) fn build_rt_rc_drop_reuse() -> Function {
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
pub(in crate::perceus_codegen) fn build_rt_alloc_reuse() -> Function {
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

pub(in crate::perceus_codegen) fn build_rt_getter(global_idx: u32) -> Function {
  let mut f = Function::new([]);
  f.instruction(&Instruction::GlobalGet(global_idx));
  f.instruction(&Instruction::End);
  f
}

pub(in crate::perceus_codegen) fn emit_inc_global(f: &mut Function, global_idx: u32) {
  f.instruction(&Instruction::GlobalGet(global_idx));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::GlobalSet(global_idx));
}

pub(in crate::perceus_codegen) fn emit_header_word1_const_desc(f: &mut Function, aligned_bytes_local: u32, desc_id: i32) {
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

pub(in crate::perceus_codegen) fn emit_header_word1_local_desc(f: &mut Function, aligned_bytes_local: u32, desc_id_local: u32) {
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

/// Emits an inline segregated free-list pop for a compile-time constant allocation size
/// (`aligned_bytes < FREE_LIST_MAX_BYTES`), falling back to `call $alloc(const_bytes)` on
/// an empty bucket or large size. Leaves the allocated `i32` pointer on top of the stack
/// with `rc = 1`, header word 1 initialized identically to `$alloc` (`aligned_bytes << 16`),
/// and `$live_allocs` / `$total_allocs` incremented.
pub(in crate::perceus_codegen) fn emit_alloc_const_bytes(cg: &mut FnCodegen<'_>, const_bytes: i32) {
  if const_bytes < 0 {
    cg.emit(Instruction::I32Const(const_bytes));
    cg.emit(Instruction::Call(FN_ALLOC));
    return;
  }

  let aligned_bytes = if const_bytes <= MIN_ALLOC_BYTES {
    MIN_ALLOC_BYTES
  } else {
    (const_bytes + 7) & !7
  };

  if aligned_bytes >= FREE_LIST_MAX_BYTES {
    cg.emit(Instruction::I32Const(const_bytes));
    cg.emit(Instruction::Call(FN_ALLOC));
    return;
  }

  let bucket = aligned_bytes >> 3;
  let head_addr = FREE_LIST_TABLE_BASE + (bucket << 2);
  let head = cg.alloc_local(ValType::I32);

  // head = load_i32(head_addr)
  cg.emit(Instruction::I32Const(head_addr));
  cg.emit(Instruction::I32Load(mem_i32(0)));
  cg.emit(Instruction::LocalTee(head));
  cg.emit(Instruction::If(BlockType::Result(ValType::I32)));
  cg.block_depth += 1;
  {
    // Pop free list head: store_i32(head_addr, load_i32(head))
    cg.emit(Instruction::I32Const(head_addr));
    cg.emit(Instruction::LocalGet(head));
    cg.emit(Instruction::I32Load(mem_i32(0)));
    cg.emit(Instruction::I32Store(mem_i32(0)));

    // Initialize rc = 1 and size_tag = aligned_bytes identically to `$alloc`
    cg.emit(Instruction::LocalGet(head));
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::I32Store(mem_i32(0)));

    cg.emit(Instruction::LocalGet(head));
    cg.emit(Instruction::I32Const(aligned_bytes << 16));
    cg.emit(Instruction::I32Store(mem_i32(4)));

    // Increment `$live_allocs` and `$total_allocs` identically to `$alloc`
    cg.emit(Instruction::GlobalGet(GLOBAL_LIVE_ALLOCS));
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::I32Add);
    cg.emit(Instruction::GlobalSet(GLOBAL_LIVE_ALLOCS));

    cg.emit(Instruction::GlobalGet(GLOBAL_TOTAL_ALLOCS));
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::I32Add);
    cg.emit(Instruction::GlobalSet(GLOBAL_TOTAL_ALLOCS));

    cg.emit(Instruction::LocalGet(head));
  }
  cg.emit(Instruction::Else);
  {
    cg.emit(Instruction::I32Const(aligned_bytes));
    cg.emit(Instruction::Call(FN_ALLOC));
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;
}

/// Allocates a fixed-size heap object of `total_bytes` via [`emit_alloc_const_bytes`],
/// writes `kind_and_size` at header offset 4, and returns the new `i32` local holding the pointer.
pub(in crate::perceus_codegen) fn emit_alloc_const_header(cg: &mut FnCodegen<'_>, total_bytes: i32, kind_and_size: i32) -> u32 {
  let ptr = cg.alloc_local(ValType::I32);
  emit_alloc_const_bytes(cg, total_bytes);
  cg.emit(Instruction::LocalTee(ptr));
  cg.emit(Instruction::I32Const(kind_and_size));
  cg.emit(Instruction::I32Store(mem_i32(4)));
  ptr
}

/// Emits an inline Perceus drop for a guaranteed childless fixed-size heap object
/// (`aligned_bytes < FREE_LIST_MAX_BYTES`). Decrements `rc` when `rc > 1`, or pushes
/// `ptr_local` directly onto its compile-time constant segregated free-list bucket
/// and decrements `$live_allocs` with zero calls to `$rc_drop`, `$rc_drop_children`, or `$free`.
pub(in crate::perceus_codegen) fn emit_drop_flat_const_bytes(cg: &mut FnCodegen<'_>, ptr_local: u32, const_bytes: i32) {
  let aligned_bytes = if const_bytes <= MIN_ALLOC_BYTES {
    MIN_ALLOC_BYTES
  } else {
    (const_bytes + 7) & !7
  };
  if aligned_bytes >= FREE_LIST_MAX_BYTES {
    emit_drop_childless_dynamic_bytes(cg, ptr_local);
    return;
  }

  let bucket = aligned_bytes >> 3;
  let head_addr = FREE_LIST_TABLE_BASE + (bucket << 2);
  let rc_tmp = cg.alloc_local(ValType::I32);

  cg.emit(Instruction::LocalGet(ptr_local));
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    cg.emit(Instruction::LocalGet(ptr_local));
    cg.emit(Instruction::I32Load(mem_i32(0)));
    cg.emit(Instruction::LocalTee(rc_tmp));
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::I32GtS);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    {
      cg.emit(Instruction::LocalGet(ptr_local));
      cg.emit(Instruction::LocalGet(rc_tmp));
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::I32Sub);
      cg.emit(Instruction::I32Store(mem_i32(0)));
    }
    cg.emit(Instruction::Else);
    {
      // Push directly onto segregated free-list head: store_i32(ptr, load_i32(head_addr)); store_i32(head_addr, ptr)
      cg.emit(Instruction::LocalGet(ptr_local));
      cg.emit(Instruction::I32Const(head_addr));
      cg.emit(Instruction::I32Load(mem_i32(0)));
      cg.emit(Instruction::I32Store(mem_i32(0)));

      cg.emit(Instruction::I32Const(head_addr));
      cg.emit(Instruction::LocalGet(ptr_local));
      cg.emit(Instruction::I32Store(mem_i32(0)));

      // live_allocs -= 1
      cg.emit(Instruction::GlobalGet(GLOBAL_LIVE_ALLOCS));
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::I32Sub);
      cg.emit(Instruction::GlobalSet(GLOBAL_LIVE_ALLOCS));
    }
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;
}

/// Emits an inline Perceus drop for a variable-size guaranteed childless heap object
/// (`List<Scalar>`, `Set<Scalar>`, `Map<Scalar, Scalar>`, `String`, `Buffer`).
/// Decrements `rc` when `rc > 1`, pushes small blocks (`MIN_ALLOC_BYTES <= size_tag < FREE_LIST_MAX_BYTES`)
/// directly onto their segregated free-list bucket and decrements `$live_allocs`,
/// or falls back to `$free(ptr_local)` for large blocks (`>= FREE_LIST_MAX_BYTES`).
pub(in crate::perceus_codegen) fn emit_drop_childless_dynamic_bytes(cg: &mut FnCodegen<'_>, ptr_local: u32) {
  let rc_tmp = cg.alloc_local(ValType::I32);
  let size_tag = cg.alloc_local(ValType::I32);
  let head_addr = cg.alloc_local(ValType::I32);

  cg.emit(Instruction::LocalGet(ptr_local));
  cg.emit(Instruction::If(BlockType::Empty));
  cg.block_depth += 1;
  {
    cg.emit(Instruction::LocalGet(ptr_local));
    cg.emit(Instruction::I32Load(mem_i32(0)));
    cg.emit(Instruction::LocalTee(rc_tmp));
    cg.emit(Instruction::I32Const(1));
    cg.emit(Instruction::I32GtS);
    cg.emit(Instruction::If(BlockType::Empty));
    cg.block_depth += 1;
    {
      cg.emit(Instruction::LocalGet(ptr_local));
      cg.emit(Instruction::LocalGet(rc_tmp));
      cg.emit(Instruction::I32Const(1));
      cg.emit(Instruction::I32Sub);
      cg.emit(Instruction::I32Store(mem_i32(0)));
    }
    cg.emit(Instruction::Else);
    {
      // size_tag = i32.load(ptr + 4) >>> 16
      cg.emit(Instruction::LocalGet(ptr_local));
      cg.emit(Instruction::I32Load(mem_i32(4)));
      cg.emit(Instruction::I32Const(16));
      cg.emit(Instruction::I32ShrU);
      cg.emit(Instruction::LocalTee(size_tag));

      // Small block fast path: MIN_ALLOC_BYTES <=u size_tag <u FREE_LIST_MAX_BYTES.
      cg.emit(Instruction::I32Const(MIN_ALLOC_BYTES));
      cg.emit(Instruction::I32Sub);
      cg.emit(Instruction::I32Const(FREE_LIST_MAX_BYTES - MIN_ALLOC_BYTES));
      cg.emit(Instruction::I32LtU);
      cg.emit(Instruction::If(BlockType::Empty));
      cg.block_depth += 1;
      {
        // head_addr = FREE_LIST_TABLE_BASE + (size_tag >> 1)
        cg.emit(Instruction::I32Const(FREE_LIST_TABLE_BASE));
        cg.emit(Instruction::LocalGet(size_tag));
        cg.emit(Instruction::I32Const(1));
        cg.emit(Instruction::I32ShrU);
        cg.emit(Instruction::I32Add);
        cg.emit(Instruction::LocalSet(head_addr));

        // Push onto segregated free-list head: store_i32(ptr, load_i32(head_addr)); store_i32(head_addr, ptr)
        cg.emit(Instruction::LocalGet(ptr_local));
        cg.emit(Instruction::LocalGet(head_addr));
        cg.emit(Instruction::I32Load(mem_i32(0)));
        cg.emit(Instruction::I32Store(mem_i32(0)));

        cg.emit(Instruction::LocalGet(head_addr));
        cg.emit(Instruction::LocalGet(ptr_local));
        cg.emit(Instruction::I32Store(mem_i32(0)));

        // live_allocs -= 1
        cg.emit(Instruction::GlobalGet(GLOBAL_LIVE_ALLOCS));
        cg.emit(Instruction::I32Const(1));
        cg.emit(Instruction::I32Sub);
        cg.emit(Instruction::GlobalSet(GLOBAL_LIVE_ALLOCS));
      }
      cg.emit(Instruction::Else);
      {
        cg.emit(Instruction::LocalGet(ptr_local));
        cg.emit(Instruction::Call(FN_FREE));
      }
      cg.emit(Instruction::End);
      cg.block_depth -= 1;
    }
    cg.emit(Instruction::End);
    cg.block_depth -= 1;
  }
  cg.emit(Instruction::End);
  cg.block_depth -= 1;
}
