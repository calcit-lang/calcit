//! String and List linear-memory runtime builders.

use super::*;

/// `$str_from_rodata(src_addr: i32, byte_len: i32) -> i32`:
/// Allocates an RC UTF-8 `String` `[rc=1, kind_and_size, byte_len, ...utf8_bytes]`
/// and copies `byte_len` bytes from static linear-memory rodata at `src_addr`.
pub(in crate::perceus_codegen) fn build_rt_str_from_rodata() -> Function {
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
/// Concatenates two consumed RC UTF-8 `String` values `a` and `b`:
/// - Zero-allocation identity fast paths when `len_b == 0` (drop `b`, return `a`)
///   or `len_a == 0` (drop `a`, return `b`).
/// - In-place append fast path when `rc(a) == 1` and `aligned_bytes(len_a + len_b) <= usable_block_bytes(a)`.
/// - Otherwise allocates a fresh RC UTF-8 `String` and drops both `a` and `b`.
pub(in crate::perceus_codegen) fn build_rt_str_concat() -> Function {
  // Param 0: a (i32)
  // Param 1: b (i32)
  // Local 2: len_a (i32)
  // Local 3: len_b (i32)
  // Local 4: total_len (i32)
  // Local 5: aligned_bytes (i32)
  // Local 6: dst (i32)
  // Local 7: usable_bytes (i32)
  let mut f = Function::new([(6, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(2));

  f.instruction(&Instruction::LocalGet(1));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalTee(3));

  // Identity fast path: len_b == 0 => drop b, return a
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    emit_fn_rc_drop(&mut f, 1);
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // Identity fast path: len_a == 0 => drop a, return b
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::I32Eqz);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    emit_fn_rc_drop(&mut f, 0);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::Return);
  }
  f.instruction(&Instruction::End);

  // total_len = len_a + len_b
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalTee(4));

  // aligned_bytes = (total_len + 19) & -8
  f.instruction(&Instruction::I32Const(19));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::I32Const(-8));
  f.instruction(&Instruction::I32And);
  f.instruction(&Instruction::LocalSet(5));

  // In-place append fast path when rc(a) == 1 (never true for static immortal strings or aliased a == b)
  // and aligned_bytes <= usable_block_bytes(a).
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(0)));
  f.instruction(&Instruction::I32Const(1));
  f.instruction(&Instruction::I32Eq);
  f.instruction(&Instruction::If(BlockType::Empty));
  {
    // size_tag = load_i32(a + 4) >>> 16
    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::I32Load(mem_i32(4)));
    f.instruction(&Instruction::I32Const(16));
    f.instruction(&Instruction::I32ShrU);
    f.instruction(&Instruction::LocalTee(7));

    // If size_tag >= FREE_LIST_MAX_BYTES (large block), load usable bytes from prefix at a - 8.
    f.instruction(&Instruction::I32Const(FREE_LIST_MAX_BYTES));
    f.instruction(&Instruction::I32GeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(LARGE_BLOCK_PREFIX_BYTES));
      f.instruction(&Instruction::I32Sub);
      f.instruction(&Instruction::I32Load(mem_i32(0)));
      f.instruction(&Instruction::LocalSet(7));
    }
    f.instruction(&Instruction::End);

    f.instruction(&Instruction::LocalGet(5));
    f.instruction(&Instruction::LocalGet(7));
    f.instruction(&Instruction::I32LeU);
    f.instruction(&Instruction::If(BlockType::Empty));
    {
      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(2));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(1));
      f.instruction(&Instruction::I32Const(12));
      f.instruction(&Instruction::I32Add);
      f.instruction(&Instruction::LocalGet(3));
      f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::LocalGet(4));
      f.instruction(&Instruction::I32Store(mem_i32(8)));

      emit_inc_global(&mut f, GLOBAL_REUSE_HITS);
      emit_fn_rc_drop(&mut f, 1);

      f.instruction(&Instruction::LocalGet(0));
      f.instruction(&Instruction::Return);
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(5));
  f.instruction(&Instruction::Call(FN_ALLOC));
  f.instruction(&Instruction::LocalTee(6));
  emit_header_word1_const_desc(&mut f, 5, DESC_STRING);
  f.instruction(&Instruction::I32Store(mem_i32(4)));

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::LocalGet(4));
  f.instruction(&Instruction::I32Store(mem_i32(8)));

  // Both len_a > 0 and len_b > 0 are guaranteed past the identity fast paths.
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::I32Const(12));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Const(12));
  f.instruction(&Instruction::I32Add);
  f.instruction(&Instruction::LocalGet(2));
  f.instruction(&Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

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

  emit_fn_rc_drop(&mut f, 0);
  emit_fn_rc_drop(&mut f, 1);

  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::End);
  f
}

/// `$str_eq_borrow(a: i32, b: i32) -> i32`:
/// Non-consuming structural byte equality check on two UTF-8 `String` pointers.
pub(in crate::perceus_codegen) fn build_rt_str_eq_borrow() -> Function {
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

    emit_fn_inc_i32(&mut f, 3);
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
pub(in crate::perceus_codegen) fn build_rt_str_char_count() -> Function {
  // Param 0: s (i32)
  // Local 1: len (i32)
  // Local 2: i (i32)
  // Local 3: chars (i32)
  let mut f = Function::new([(3, ValType::I32)]);

  f.instruction(&Instruction::LocalGet(0));
  f.instruction(&Instruction::I32Load(mem_i32(8)));
  f.instruction(&Instruction::LocalSet(1));

  // 8-byte SWAR ASCII fast path: advance 8 bytes/chars at a time while all 8 bytes are ASCII.
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I64Load(MemArg {
      offset: 12,
      align: 0,
      memory_index: 0,
    }));
    f.instruction(&Instruction::I64Const(-9187201950435737472i64));
    f.instruction(&Instruction::I64And);
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::I64Ne);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(2));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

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

    emit_fn_inc_i32(&mut f, 2);
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  emit_fn_rc_drop(&mut f, 0);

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
pub(in crate::perceus_codegen) fn build_rt_list_prepare_push(is_prepend: bool) -> Function {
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

        emit_fn_inc_i32(&mut f, 7);
        f.instruction(&Instruction::Br(0));
      }
      f.instruction(&Instruction::End);
      f.instruction(&Instruction::End);
    }
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  emit_fn_rc_drop(&mut f, 0);
  f.instruction(&Instruction::LocalGet(6));
  f.instruction(&Instruction::End);
  f
}

/// `$list_remove_at(xs: i32, idx: i32, desc_id: i32) -> i32`:
/// Removes element `idx` from `List<T>` (in place when `rc == 1`, persistent copy when `rc > 1`).
pub(in crate::perceus_codegen) fn build_rt_list_remove_at() -> Function {
  // Params: 0=xs, 1=idx, 2=desc_id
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
    f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
    f.instruction(&Instruction::I32Eq);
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
  f.instruction(&Instruction::I32Const(DESC_LIST_HEAP));
  f.instruction(&Instruction::I32Eq);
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

      emit_fn_inc_i32(&mut f, 8);
      f.instruction(&Instruction::Br(0));
    }
    f.instruction(&Instruction::End);
    f.instruction(&Instruction::End);
  }
  f.instruction(&Instruction::End);

  emit_fn_rc_drop(&mut f, 0);
  f.instruction(&Instruction::LocalGet(7));
  f.instruction(&Instruction::End);
  f
}

/// `$str_char_to_byte(s: i32, char_idx: i32) -> i32`:
/// Non-consuming borrow helper returning the UTF-8 byte offset (`0..=byte_len`)
/// corresponding to `char_idx` Unicode scalar values in `s`.
pub(in crate::perceus_codegen) fn build_rt_str_char_to_byte() -> Function {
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

  // 8-byte SWAR ASCII fast path: advance 8 bytes/chars while all 8 bytes are ASCII.
  f.instruction(&Instruction::Block(BlockType::Empty));
  f.instruction(&Instruction::Loop(BlockType::Empty));
  {
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(2));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalGet(1));
    f.instruction(&Instruction::I32GtU);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(0));
    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::I64Load(MemArg {
      offset: 12,
      align: 0,
      memory_index: 0,
    }));
    f.instruction(&Instruction::I64Const(-9187201950435737472i64));
    f.instruction(&Instruction::I64And);
    f.instruction(&Instruction::I64Const(0));
    f.instruction(&Instruction::I64Ne);
    f.instruction(&Instruction::BrIf(1));

    f.instruction(&Instruction::LocalGet(3));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(3));

    f.instruction(&Instruction::LocalGet(4));
    f.instruction(&Instruction::I32Const(8));
    f.instruction(&Instruction::I32Add);
    f.instruction(&Instruction::LocalSet(4));

    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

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

    emit_fn_inc_i32(&mut f, 4);
    f.instruction(&Instruction::Br(0));
  }
  f.instruction(&Instruction::End);
  f.instruction(&Instruction::End);

  f.instruction(&Instruction::LocalGet(3));
  f.instruction(&Instruction::End);
  f
}
