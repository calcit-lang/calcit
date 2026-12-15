//! Unified `cabi_realloc`, `$cabi_free`, UTF-8 validation, byte-copy, and recursive CABI drop helpers.

use std::collections::BTreeMap;

use wasm_encoder::{BlockType, Function, Instruction, ValType};

use crate::perceus_codegen::{
  FN_ALLOC, FN_FREE, FREE_LIST_MAX_BYTES, HEAP_BASE, LARGE_BLOCK_SIZE_TAG, MIN_ALLOC_BYTES, mem_i32, mem_u8,
};

use super::cabi_types::{CabiType, cabi_enum_discrim_size, cabi_fields_layout, cabi_memory_layout, cabi_variant_cases_layout};
use super::{RawFnBuilder, mem_i16};

// ---------------------------------------------------------------------------
// Unified `cabi_realloc` + `$cabi_free` + UTF-8 + Byte Copy Helpers
// ---------------------------------------------------------------------------

/// `$cabi_free(ptr: i32, size: i32) -> ()`:
/// Reclaims a Canonical ABI buffer back to Perceus `FN_FREE`, decrementing `$live_allocs`
/// and returning the block to the small (`< 1024`) or coalescing large (`>= 1024`) free list.
pub(super) fn build_cabi_free_fn(import_offset: u32) -> Function {
  let mut b = RawFnBuilder::new(2);
  let word = b.i32();
  let hdr_ptr = b.i32();

  b.extend([
    Instruction::LocalGet(0),
    Instruction::I32Const(HEAP_BASE),
    Instruction::I32LtU,
    Instruction::LocalGet(1),
    Instruction::I32Const(0),
    Instruction::I32LeS,
    Instruction::I32Or,
    Instruction::If(BlockType::Empty),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::I32Const(8),
    Instruction::I32Sub,
    Instruction::I32Load(mem_i32(0)),
    Instruction::LocalTee(word),
    Instruction::I32Const(0),
    Instruction::I32LtS,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::LocalGet(0),
    Instruction::LocalGet(word),
    Instruction::I32Add,
    Instruction::Else,
    Instruction::LocalGet(0),
    Instruction::I32Const(8),
    Instruction::I32Sub,
    Instruction::End,
    Instruction::LocalSet(hdr_ptr),
    Instruction::LocalGet(hdr_ptr),
    Instruction::Call(import_offset + FN_FREE),
  ]);
  b.finish()
}

/// `cabi_realloc(old_ptr: i32, old_size: i32, align: i32, new_size: i32) -> i32`:
/// Component Model Canonical ABI allocator backed directly by Perceus `FN_ALLOC` / `$cabi_free`.
///
/// Layout:
/// - `align <= 8`: `hdr_ptr = FN_ALLOC(((8 + max(new_size, 8)) + 7) & !7)`,
///   `hdr_ptr[0] = 1`, `hdr_ptr[4] = size_tag << 16`, `user_ptr = hdr_ptr + 8`.
/// - `align > 8`: over-allocates by `align - 1`, aligns `user_ptr` up to `align`, and if
///   `user_ptr > hdr_ptr + 8`, writes negative delta `hdr_ptr - user_ptr` (`< 0`) at `user_ptr - 8`.
pub(super) fn build_cabi_realloc_fn(import_offset: u32, cabi_free_idx: u32) -> Function {
  // params: 0 = old_ptr, 1 = old_size, 2 = align, 3 = new_size
  let mut b = RawFnBuilder::new(4);
  let payload = b.i32();
  let total_bytes = b.i32();
  let hdr_ptr = b.i32();
  let size_tag = b.i32();
  let user_ptr = b.i32();
  let copy_len = b.i32();

  // Validate align > 0 && power-of-two && old_size >= 0 && new_size >= 0.
  b.extend([
    Instruction::LocalGet(2),
    Instruction::I32Const(0),
    Instruction::I32LeS,
    Instruction::LocalGet(2),
    Instruction::LocalGet(2),
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::I32And,
    Instruction::I32Const(0),
    Instruction::I32Ne,
    Instruction::I32Or,
    Instruction::LocalGet(1),
    Instruction::I32Const(0),
    Instruction::I32LtS,
    Instruction::I32Or,
    Instruction::LocalGet(3),
    Instruction::I32Const(0),
    Instruction::I32LtS,
    Instruction::I32Or,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);

  // If new_size == 0: free old allocation if any and return well-aligned sentinel `align`.
  b.extend([
    Instruction::LocalGet(3),
    Instruction::I32Eqz,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(0),
    Instruction::I32Const(0),
    Instruction::I32Ne,
    Instruction::LocalGet(1),
    Instruction::I32Const(0),
    Instruction::I32GtS,
    Instruction::I32And,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(0),
    Instruction::LocalGet(1),
    Instruction::Call(cabi_free_idx),
    Instruction::End,
    Instruction::LocalGet(2),
    Instruction::Return,
    Instruction::End,
  ]);

  // payload = max(new_size, 8)
  b.extend([
    Instruction::LocalGet(3),
    Instruction::I32Const(8),
    Instruction::I32LtS,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::I32Const(8),
    Instruction::Else,
    Instruction::LocalGet(3),
    Instruction::End,
    Instruction::LocalSet(payload),
  ]);

  // Compute total_bytes (checked against i32 overflow).
  b.extend([
    Instruction::LocalGet(2),
    Instruction::I32Const(8),
    Instruction::I32LeU,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::LocalGet(payload),
    Instruction::I32Const(8 + 7),
    Instruction::I32Add,
    Instruction::I32Const(!7),
    Instruction::I32And,
    Instruction::Else,
    Instruction::LocalGet(payload),
    Instruction::LocalGet(2),
    Instruction::I32Add,
    Instruction::I32Const(8 - 1 + 7),
    Instruction::I32Add,
    Instruction::I32Const(!7),
    Instruction::I32And,
    Instruction::End,
    Instruction::LocalTee(total_bytes),
    Instruction::LocalGet(payload),
    Instruction::I32LtU,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
  ]);

  // hdr_ptr = FN_ALLOC(total_bytes)
  b.extend([
    Instruction::LocalGet(total_bytes),
    Instruction::Call(import_offset + FN_ALLOC),
    Instruction::LocalSet(hdr_ptr),
    Instruction::LocalGet(total_bytes),
    Instruction::I32Const(FREE_LIST_MAX_BYTES),
    Instruction::I32LtU,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::LocalGet(total_bytes),
    Instruction::Else,
    Instruction::I32Const(LARGE_BLOCK_SIZE_TAG),
    Instruction::End,
    Instruction::LocalSet(size_tag),
    Instruction::LocalGet(hdr_ptr),
    Instruction::I32Const(1),
    Instruction::I32Store(mem_i32(0)),
    Instruction::LocalGet(hdr_ptr),
    Instruction::LocalGet(size_tag),
    Instruction::I32Const(16),
    Instruction::I32Shl,
    Instruction::I32Store(mem_i32(4)),
  ]);

  // Compute user_ptr and record back-offset if align > 8 shifted past hdr_ptr + 8.
  b.extend([
    Instruction::LocalGet(2),
    Instruction::I32Const(8),
    Instruction::I32LeU,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(hdr_ptr),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalSet(user_ptr),
    Instruction::Else,
    Instruction::LocalGet(hdr_ptr),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalGet(2),
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::I32Add,
    Instruction::LocalGet(2),
    Instruction::I32Const(1),
    Instruction::I32Sub,
    Instruction::I32Const(-1),
    Instruction::I32Xor,
    Instruction::I32And,
    Instruction::LocalTee(user_ptr),
    Instruction::LocalGet(hdr_ptr),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::I32GtU,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(user_ptr),
    Instruction::I32Const(8),
    Instruction::I32Sub,
    Instruction::LocalGet(hdr_ptr),
    Instruction::LocalGet(user_ptr),
    Instruction::I32Sub,
    Instruction::I32Store(mem_i32(0)),
    Instruction::End,
    Instruction::End,
  ]);

  // Copy old bytes and free old block when resizing.
  b.extend([
    Instruction::LocalGet(0),
    Instruction::I32Const(0),
    Instruction::I32Ne,
    Instruction::LocalGet(1),
    Instruction::I32Const(0),
    Instruction::I32GtS,
    Instruction::I32And,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(1),
    Instruction::LocalGet(3),
    Instruction::I32LtU,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::LocalGet(1),
    Instruction::Else,
    Instruction::LocalGet(3),
    Instruction::End,
    Instruction::LocalSet(copy_len),
    Instruction::LocalGet(user_ptr),
    Instruction::LocalGet(0),
    Instruction::LocalGet(copy_len),
    Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 },
    Instruction::LocalGet(0),
    Instruction::LocalGet(1),
    Instruction::Call(cabi_free_idx),
    Instruction::End,
    Instruction::LocalGet(user_ptr),
  ]);
  b.finish()
}

/// `$utf8_valid(ptr: i32, len: i32) -> i32` (`1` = valid RFC 3629 UTF-8, `0` = invalid).
pub(super) fn build_utf8_valid_fn() -> Function {
  let mut b = RawFnBuilder::new(2);
  let i = b.i32();
  let b0 = b.i32();
  let b1 = b.i32();
  let b2 = b.i32();
  let b3 = b.i32();

  b.extend([
    Instruction::I32Const(0),
    Instruction::LocalSet(i),
    Instruction::Block(BlockType::Empty),
    Instruction::Loop(BlockType::Empty),
    Instruction::LocalGet(i),
    Instruction::LocalGet(1),
    Instruction::I32GeU,
    Instruction::BrIf(1),
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(0)),
    Instruction::LocalTee(b0),
    Instruction::I32Const(0x80),
    Instruction::I32LtU,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(i),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalSet(i),
    Instruction::Br(1),
    Instruction::End,
  ]);

  // 2-byte: 0xC2..=0xDF, b1 in 0x80..=0xBF
  b.extend([
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xC2),
    Instruction::I32GeU,
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xDF),
    Instruction::I32LeU,
    Instruction::I32And,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(i),
    Instruction::I32Const(1),
    Instruction::I32Add,
    Instruction::LocalGet(1),
    Instruction::I32GeU,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(1)),
    Instruction::I32Const(0xC0),
    Instruction::I32And,
    Instruction::I32Const(0x80),
    Instruction::I32Ne,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(i),
    Instruction::I32Const(2),
    Instruction::I32Add,
    Instruction::LocalSet(i),
    Instruction::Br(1),
    Instruction::End,
  ]);

  // 3-byte: 0xE0..=0xEF
  b.extend([
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xE0),
    Instruction::I32GeU,
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xEF),
    Instruction::I32LeU,
    Instruction::I32And,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(i),
    Instruction::I32Const(2),
    Instruction::I32Add,
    Instruction::LocalGet(1),
    Instruction::I32GeU,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(1)),
    Instruction::LocalSet(b1),
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(2)),
    Instruction::LocalSet(b2),
    Instruction::LocalGet(b1),
    Instruction::I32Const(0xC0),
    Instruction::I32And,
    Instruction::I32Const(0x80),
    Instruction::I32Ne,
    Instruction::LocalGet(b2),
    Instruction::I32Const(0xC0),
    Instruction::I32And,
    Instruction::I32Const(0x80),
    Instruction::I32Ne,
    Instruction::I32Or,
    // Overlong E0 80..9F
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xE0),
    Instruction::I32Eq,
    Instruction::LocalGet(b1),
    Instruction::I32Const(0xA0),
    Instruction::I32LtU,
    Instruction::I32And,
    Instruction::I32Or,
    // UTF-16 surrogates ED A0..BF
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xED),
    Instruction::I32Eq,
    Instruction::LocalGet(b1),
    Instruction::I32Const(0xA0),
    Instruction::I32GeU,
    Instruction::I32And,
    Instruction::I32Or,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(i),
    Instruction::I32Const(3),
    Instruction::I32Add,
    Instruction::LocalSet(i),
    Instruction::Br(1),
    Instruction::End,
  ]);

  // 4-byte: 0xF0..=0xF4
  b.extend([
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xF0),
    Instruction::I32GeU,
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xF4),
    Instruction::I32LeU,
    Instruction::I32And,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(i),
    Instruction::I32Const(3),
    Instruction::I32Add,
    Instruction::LocalGet(1),
    Instruction::I32GeU,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(1)),
    Instruction::LocalSet(b1),
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(2)),
    Instruction::LocalSet(b2),
    Instruction::LocalGet(0),
    Instruction::LocalGet(i),
    Instruction::I32Add,
    Instruction::I32Load8U(mem_u8(3)),
    Instruction::LocalSet(b3),
    Instruction::LocalGet(b1),
    Instruction::I32Const(0xC0),
    Instruction::I32And,
    Instruction::I32Const(0x80),
    Instruction::I32Ne,
    Instruction::LocalGet(b2),
    Instruction::I32Const(0xC0),
    Instruction::I32And,
    Instruction::I32Const(0x80),
    Instruction::I32Ne,
    Instruction::I32Or,
    Instruction::LocalGet(b3),
    Instruction::I32Const(0xC0),
    Instruction::I32And,
    Instruction::I32Const(0x80),
    Instruction::I32Ne,
    Instruction::I32Or,
    // Overlong F0 80..8F
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xF0),
    Instruction::I32Eq,
    Instruction::LocalGet(b1),
    Instruction::I32Const(0x90),
    Instruction::I32LtU,
    Instruction::I32And,
    Instruction::I32Or,
    // > U+10FFFF: F4 90..BF
    Instruction::LocalGet(b0),
    Instruction::I32Const(0xF4),
    Instruction::I32Eq,
    Instruction::LocalGet(b1),
    Instruction::I32Const(0x90),
    Instruction::I32GeU,
    Instruction::I32And,
    Instruction::I32Or,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::LocalGet(i),
    Instruction::I32Const(4),
    Instruction::I32Add,
    Instruction::LocalSet(i),
    Instruction::Br(1),
    Instruction::End,
    Instruction::I32Const(0),
    Instruction::Return,
    Instruction::End,
    Instruction::End,
    Instruction::I32Const(1),
  ]);
  b.finish()
}

/// `$copy_bytes_to_perceus(src_ptr: i32, byte_len: i32) -> perceus_ptr: i32` for `DESC_STRING` or `DESC_BUFFER`.
pub(super) fn build_copy_bytes_to_perceus_fn(import_offset: u32, desc_id: i32) -> Function {
  let mut b = RawFnBuilder::new(2);
  let aligned = b.i32();
  let size_tag = b.i32();
  let out = b.i32();

  b.extend([
    Instruction::LocalGet(1),
    Instruction::I32Const(12 + 7),
    Instruction::I32Add,
    Instruction::I32Const(!7),
    Instruction::I32And,
    Instruction::LocalTee(aligned),
    Instruction::I32Const(MIN_ALLOC_BYTES),
    Instruction::I32LtU,
    Instruction::If(BlockType::Empty),
    Instruction::I32Const(MIN_ALLOC_BYTES),
    Instruction::LocalSet(aligned),
    Instruction::End,
    Instruction::LocalGet(aligned),
    Instruction::I32Const(FREE_LIST_MAX_BYTES),
    Instruction::I32LtU,
    Instruction::If(BlockType::Result(ValType::I32)),
    Instruction::LocalGet(aligned),
    Instruction::Else,
    Instruction::I32Const(LARGE_BLOCK_SIZE_TAG),
    Instruction::End,
    Instruction::LocalSet(size_tag),
    Instruction::LocalGet(aligned),
    Instruction::Call(import_offset + FN_ALLOC),
    Instruction::LocalTee(out),
    Instruction::I32Const(1),
    Instruction::I32Store(mem_i32(0)),
    Instruction::LocalGet(out),
    Instruction::LocalGet(size_tag),
    Instruction::I32Const(16),
    Instruction::I32Shl,
    Instruction::I32Const(desc_id),
    Instruction::I32Or,
    Instruction::I32Store(mem_i32(4)),
    Instruction::LocalGet(out),
    Instruction::LocalGet(1),
    Instruction::I32Store(mem_i32(8)),
    Instruction::LocalGet(1),
    Instruction::I32Const(0),
    Instruction::I32GtU,
    Instruction::If(BlockType::Empty),
    Instruction::LocalGet(out),
    Instruction::I32Const(12),
    Instruction::I32Add,
    Instruction::LocalGet(0),
    Instruction::LocalGet(1),
    Instruction::MemoryCopy { src_mem: 0, dst_mem: 0 },
    Instruction::End,
    Instruction::LocalGet(out),
  ]);
  b.finish()
}

// ---------------------------------------------------------------------------
// Recursive CABI Memory Drop (`cabi_post_*` & Indirect Import Scratch)
// ---------------------------------------------------------------------------

pub(super) fn build_cabi_drop_mem_fn(ty: &CabiType, cabi_free_idx: u32, drop_fns: &BTreeMap<CabiType, u32>) -> Function {
  // param 0: addr_of_cabi_value (i32)
  let mut b = RawFnBuilder::new(1);
  match ty {
    CabiType::String | CabiType::Buffer => {
      let ptr = b.i32();
      let len = b.i32();
      b.extend([
        Instruction::LocalGet(0),
        Instruction::I32Load(mem_i32(0)),
        Instruction::LocalSet(ptr),
        Instruction::LocalGet(0),
        Instruction::I32Load(mem_i32(4)),
        Instruction::LocalSet(len),
        Instruction::LocalGet(ptr),
        Instruction::I32Const(0),
        Instruction::I32Ne,
        Instruction::LocalGet(len),
        Instruction::I32Const(0),
        Instruction::I32GtU,
        Instruction::I32And,
        Instruction::If(BlockType::Empty),
        Instruction::LocalGet(ptr),
        Instruction::LocalGet(len),
        Instruction::Call(cabi_free_idx),
        Instruction::End,
      ]);
    }
    CabiType::List(elem_ty) => {
      let ptr = b.i32();
      let len = b.i32();
      let idx = b.i32();
      let elem_layout = cabi_memory_layout(elem_ty);
      b.extend([
        Instruction::LocalGet(0),
        Instruction::I32Load(mem_i32(0)),
        Instruction::LocalSet(ptr),
        Instruction::LocalGet(0),
        Instruction::I32Load(mem_i32(4)),
        Instruction::LocalSet(len),
      ]);
      if let Some(&elem_drop) = drop_fns.get(elem_ty.as_ref()) {
        b.extend([
          Instruction::I32Const(0),
          Instruction::LocalSet(idx),
          Instruction::Block(BlockType::Empty),
          Instruction::Loop(BlockType::Empty),
          Instruction::LocalGet(idx),
          Instruction::LocalGet(len),
          Instruction::I32GeU,
          Instruction::BrIf(1),
          Instruction::LocalGet(ptr),
          Instruction::LocalGet(idx),
          Instruction::I32Const(elem_layout.size),
          Instruction::I32Mul,
          Instruction::I32Add,
          Instruction::Call(elem_drop),
          Instruction::LocalGet(idx),
          Instruction::I32Const(1),
          Instruction::I32Add,
          Instruction::LocalSet(idx),
          Instruction::Br(0),
          Instruction::End,
          Instruction::End,
        ]);
      }
      if elem_layout.size > 0 {
        b.extend([
          Instruction::LocalGet(ptr),
          Instruction::I32Const(0),
          Instruction::I32Ne,
          Instruction::LocalGet(len),
          Instruction::I32Const(0),
          Instruction::I32GtU,
          Instruction::I32And,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(ptr),
          Instruction::LocalGet(len),
          Instruction::I32Const(elem_layout.size),
          Instruction::I32Mul,
          Instruction::Call(cabi_free_idx),
          Instruction::End,
        ]);
      }
    }
    CabiType::Tuple(items) => {
      let (_, offsets) = cabi_fields_layout(items.iter());
      for (item_ty, off) in items.iter().zip(offsets) {
        if let Some(&d_idx) = drop_fns.get(item_ty) {
          b.extend([
            Instruction::LocalGet(0),
            Instruction::I32Const(off),
            Instruction::I32Add,
            Instruction::Call(d_idx),
          ]);
        }
      }
    }
    CabiType::Struct { wit_fields, .. } => {
      let (_, offsets) = cabi_fields_layout(wit_fields.iter().map(|(_, t)| t));
      for ((_, ft), off) in wit_fields.iter().zip(offsets) {
        if let Some(&d_idx) = drop_fns.get(ft) {
          b.extend([
            Instruction::LocalGet(0),
            Instruction::I32Const(off),
            Instruction::I32Add,
            Instruction::Call(d_idx),
          ]);
        }
      }
    }
    CabiType::Option(inner) => {
      let cases = [vec![], vec![(**inner).clone()]];
      let (_, payload_off, _) = cabi_variant_cases_layout(&cases);
      if let Some(&d_idx) = drop_fns.get(inner.as_ref()) {
        b.extend([
          Instruction::LocalGet(0),
          Instruction::I32Load8U(mem_u8(0)),
          Instruction::I32Const(1),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(0),
          Instruction::I32Const(payload_off),
          Instruction::I32Add,
          Instruction::Call(d_idx),
          Instruction::End,
        ]);
      }
    }
    CabiType::Result(ok, err) => {
      let cases = [vec![(**ok).clone()], vec![(**err).clone()]];
      let (_, payload_off, _) = cabi_variant_cases_layout(&cases);
      let disc = b.i32();
      b.extend([
        Instruction::LocalGet(0),
        Instruction::I32Load8U(mem_u8(0)),
        Instruction::LocalSet(disc),
      ]);
      if let Some(&ok_d) = drop_fns.get(ok.as_ref()) {
        b.extend([
          Instruction::LocalGet(disc),
          Instruction::I32Eqz,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(0),
          Instruction::I32Const(payload_off),
          Instruction::I32Add,
          Instruction::Call(ok_d),
          Instruction::End,
        ]);
      }
      if let Some(&err_d) = drop_fns.get(err.as_ref()) {
        b.extend([
          Instruction::LocalGet(disc),
          Instruction::I32Const(1),
          Instruction::I32Eq,
          Instruction::If(BlockType::Empty),
          Instruction::LocalGet(0),
          Instruction::I32Const(payload_off),
          Instruction::I32Add,
          Instruction::Call(err_d),
          Instruction::End,
        ]);
      }
    }
    CabiType::Enum { wit_variants, .. } => {
      let cases: Vec<Vec<CabiType>> = wit_variants.iter().map(|(_, p)| p.clone()).collect();
      let (_, payload_off, payloads_layout) = cabi_variant_cases_layout(&cases);
      let disc_sz = cabi_enum_discrim_size(wit_variants.len());
      let disc = b.i32();
      b.emit(Instruction::LocalGet(0));
      b.emit(match disc_sz {
        1 => Instruction::I32Load8U(mem_u8(0)),
        2 => Instruction::I32Load16U(mem_i16(0)),
        _ => Instruction::I32Load(mem_i32(0)),
      });
      b.emit(Instruction::LocalSet(disc));
      for (v_idx, ((_, payloads), (_, p_offsets))) in wit_variants.iter().zip(payloads_layout).enumerate() {
        if payloads.iter().any(|pt| drop_fns.contains_key(pt)) {
          b.extend([
            Instruction::LocalGet(disc),
            Instruction::I32Const(v_idx as i32),
            Instruction::I32Eq,
            Instruction::If(BlockType::Empty),
          ]);
          for (pt, off) in payloads.iter().zip(p_offsets) {
            if let Some(&d_idx) = drop_fns.get(pt) {
              b.extend([
                Instruction::LocalGet(0),
                Instruction::I32Const(payload_off + off),
                Instruction::I32Add,
                Instruction::Call(d_idx),
              ]);
            }
          }
          b.emit(Instruction::End);
        }
      }
    }
    _ => {}
  }
  b.finish()
}
