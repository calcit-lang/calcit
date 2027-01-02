//! Perceus-aware persistent 32-way bitmap-indexed HAMT runtime for `Map<K, V>` and `Set<T>`.
//!
//! ### Memory Layout
//! - **Outer `Set` / `Map` Root Cell (`16` bytes, `DESC_SET_SCALAR..=DESC_MAP_HH` = `4..=9`)**:
//!   - `+0`: `rc: i32`
//!   - `+4`: `(16 << 16) | outer_desc`
//!   - `+8`: `len: i32` (`O(1)` total entry count)
//!   - `+12`: `root_ptr: i32` (`0` when `len == 0`, else pointer to root HAMT node)
//! - **Inline Entries**:
//!   - `Set` entry (`16` bytes): `[elem_bits: i64 @ +0, hash: i32 @ +8, flags: i32 @ +12]`
//!   - `Map` entry (`24` bytes): `[key_bits: i64 @ +0, val_bits: i64 @ +8, hash: i32 @ +16, flags: i32 @ +20]`
//!     where `flags = key_mode | (val_mode << 8)`.
//! - **Bitmap HAMT Node (`DESC_HAMT_*` = `outer_desc + 16` = `20..=25`)**:
//!   - `+0`: `rc: i32`
//!   - `+4`: `(size_tag << 16) | bitmap_desc`
//!   - `+8`: `data_map: i32` (bitmap of inline entries at this 5-bit hash slice)
//!   - `+12`: `node_map: i32` (bitmap of child sub-node pointers; `(data_map & node_map) == 0`)
//!   - `+16`: `popcnt(data_map)` inline entries (`16`B or `24`B each, 8-byte aligned)
//!   - `+16 + popcnt(data_map) * entry_bytes`: `popcnt(node_map)` `i32` child node pointers
//! - **Hash-Collision Leaf Node at depth 7 / `shift == 35` (`DESC_HAMT_COLL_*` = `outer_desc + 22` = `26..=31`)**:
//!   - `+0`: `rc: i32`
//!   - `+4`: `(size_tag << 16) | coll_desc`
//!   - `+8`: `hash: i32` (shared 32-bit hash of all entries in this collision bucket)
//!   - `+12`: `count: i32` (`>= 2`)
//!   - `+16`: `count` inline entries (`16`B or `24`B each)

use super::*;

const HAMT_CURSOR_BYTES: i32 = 80;

struct RawFnBuilder {
  param_count: u32,
  extra_locals: Vec<ValType>,
  instrs: Vec<Instruction<'static>>,
  block_depth: usize,
}

impl RawFnBuilder {
  fn new(param_count: u32) -> Self {
    Self {
      param_count,
      extra_locals: Vec::new(),
      instrs: Vec::new(),
      block_depth: 0,
    }
  }

  fn alloc(&mut self, vt: ValType) -> u32 {
    let idx = self.param_count + (self.extra_locals.len() as u32);
    self.extra_locals.push(vt);
    idx
  }

  fn alloc_i32(&mut self) -> u32 {
    self.alloc(ValType::I32)
  }

  fn alloc_i64(&mut self) -> u32 {
    self.alloc(ValType::I64)
  }

  fn alloc_f64(&mut self) -> u32 {
    self.alloc(ValType::F64)
  }

  fn op(&mut self, instr: Instruction<'static>) {
    match &instr {
      Instruction::Block(_) | Instruction::Loop(_) | Instruction::If(_) => {
        self.block_depth += 1;
      }
      Instruction::End => {
        debug_assert!(self.block_depth > 0, "unbalanced End in RawFnBuilder");
        self.block_depth -= 1;
      }
      _ => {}
    }
    self.instrs.push(instr);
  }

  fn inc_i32(&mut self, local: u32) {
    self.op(Instruction::LocalGet(local));
    self.op(Instruction::I32Const(1));
    self.op(Instruction::I32Add);
    self.op(Instruction::LocalSet(local));
  }

  fn finish(self) -> Function {
    debug_assert_eq!(self.block_depth, 0, "unclosed WASM block in RawFnBuilder");
    let mut locals_rle: Vec<(u32, ValType)> = Vec::new();
    for vt in self.extra_locals {
      if let Some((cnt, last)) = locals_rle.last_mut()
        && *last == vt
      {
        *cnt += 1;
      } else {
        locals_rle.push((1, vt));
      }
    }
    let mut f = Function::new(locals_rle);
    for instr in self.instrs {
      f.instruction(&instr);
    }
    f.instruction(&Instruction::End);
    f
  }
}

/// Emits `dst = $alloc(bytes)` and sets `header_word1` descriptor to `desc_local` while preserving `$alloc`'s size_tag.
fn emit_alloc_typed(fb: &mut RawFnBuilder, bytes_local: u32, desc_local: u32, dst_local: u32) {
  fb.op(Instruction::LocalGet(bytes_local));
  fb.op(Instruction::Call(FN_ALLOC));
  fb.op(Instruction::LocalTee(dst_local));
  fb.op(Instruction::LocalGet(dst_local));
  fb.op(Instruction::I32Load(mem_i32(4)));
  fb.op(Instruction::I32Const(-65536));
  fb.op(Instruction::I32And);
  fb.op(Instruction::LocalGet(desc_local));
  fb.op(Instruction::I32Const(0xFFFF));
  fb.op(Instruction::I32And);
  fb.op(Instruction::I32Or);
  fb.op(Instruction::I32Store(mem_i32(4)));
}

/// Computes `is_map`, `entry_bytes`, `key_is_heap`, and `val_is_heap` from `outer_desc` (`4..=9`).
fn emit_decode_outer_desc(fb: &mut RawFnBuilder, outer_desc: u32, is_map: u32, entry_bytes: u32, key_heap: u32, val_heap: u32) {
  // is_map = outer_desc >=u DESC_MAP_SS (6)
  fb.op(Instruction::LocalGet(outer_desc));
  fb.op(Instruction::I32Const(DESC_MAP_SS));
  fb.op(Instruction::I32GeU);
  fb.op(Instruction::LocalSet(is_map));

  // entry_bytes = select(24, 16, is_map)
  fb.op(Instruction::I32Const(24));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::LocalGet(is_map));
  fb.op(Instruction::Select);
  fb.op(Instruction::LocalSet(entry_bytes));

  // key_heap = (outer_desc == DESC_SET_HEAP) || (outer_desc >=u DESC_MAP_HS)
  fb.op(Instruction::LocalGet(outer_desc));
  fb.op(Instruction::I32Const(DESC_SET_HEAP));
  fb.op(Instruction::I32Eq);
  fb.op(Instruction::LocalGet(outer_desc));
  fb.op(Instruction::I32Const(DESC_MAP_HS));
  fb.op(Instruction::I32GeU);
  fb.op(Instruction::I32Or);
  fb.op(Instruction::LocalSet(key_heap));

  // val_heap = (outer_desc == DESC_MAP_SH) || (outer_desc == DESC_MAP_HH)
  fb.op(Instruction::LocalGet(outer_desc));
  fb.op(Instruction::I32Const(DESC_MAP_SH));
  fb.op(Instruction::I32Eq);
  fb.op(Instruction::LocalGet(outer_desc));
  fb.op(Instruction::I32Const(DESC_MAP_HH));
  fb.op(Instruction::I32Eq);
  fb.op(Instruction::I32Or);
  fb.op(Instruction::LocalSet(val_heap));
}

/// Writes `(key_bits, [val_bits], hash, flags)` into `entry_addr`.
#[allow(clippy::too_many_arguments)]
fn emit_write_entry(fb: &mut RawFnBuilder, entry_addr: u32, is_map: u32, key_bits: u32, val_bits: u32, hash: u32, flags: u32) {
  fb.op(Instruction::LocalGet(entry_addr));
  fb.op(Instruction::LocalGet(key_bits));
  fb.op(Instruction::I64Store(mem_i64(0)));

  fb.op(Instruction::LocalGet(is_map));
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(entry_addr));
    fb.op(Instruction::LocalGet(val_bits));
    fb.op(Instruction::I64Store(mem_i64(8)));

    fb.op(Instruction::LocalGet(entry_addr));
    fb.op(Instruction::LocalGet(hash));
    fb.op(Instruction::I32Store(mem_i32(16)));

    fb.op(Instruction::LocalGet(entry_addr));
    fb.op(Instruction::LocalGet(flags));
    fb.op(Instruction::I32Store(mem_i32(20)));
  }
  fb.op(Instruction::Else);
  {
    fb.op(Instruction::LocalGet(entry_addr));
    fb.op(Instruction::LocalGet(hash));
    fb.op(Instruction::I32Store(mem_i32(8)));

    fb.op(Instruction::LocalGet(entry_addr));
    fb.op(Instruction::LocalGet(flags));
    fb.op(Instruction::I32Store(mem_i32(12)));
  }
  fb.op(Instruction::End);
}

/// Reads `(key_bits, val_bits, hash, flags)` from `entry_addr`.
#[allow(clippy::too_many_arguments)]
fn emit_read_entry(fb: &mut RawFnBuilder, entry_addr: u32, is_map: u32, out_key: u32, out_val: u32, out_hash: u32, out_flags: u32) {
  fb.op(Instruction::LocalGet(entry_addr));
  fb.op(Instruction::I64Load(mem_i64(0)));
  fb.op(Instruction::LocalSet(out_key));

  fb.op(Instruction::LocalGet(is_map));
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(entry_addr));
    fb.op(Instruction::I64Load(mem_i64(8)));
    fb.op(Instruction::LocalSet(out_val));

    fb.op(Instruction::LocalGet(entry_addr));
    fb.op(Instruction::I32Load(mem_i32(16)));
    fb.op(Instruction::LocalSet(out_hash));

    fb.op(Instruction::LocalGet(entry_addr));
    fb.op(Instruction::I32Load(mem_i32(20)));
    fb.op(Instruction::LocalSet(out_flags));
  }
  fb.op(Instruction::Else);
  {
    fb.op(Instruction::I64Const(0));
    fb.op(Instruction::LocalSet(out_val));

    fb.op(Instruction::LocalGet(entry_addr));
    fb.op(Instruction::I32Load(mem_i32(8)));
    fb.op(Instruction::LocalSet(out_hash));

    fb.op(Instruction::LocalGet(entry_addr));
    fb.op(Instruction::I32Load(mem_i32(12)));
    fb.op(Instruction::LocalSet(out_flags));
  }
  fb.op(Instruction::End);
}

/// Calls `rc_fn` (`FN_RC_DUP` or `FN_RC_DROP`) on heap key and/or heap val of `entry_addr`.
fn emit_entry_rc_op(fb: &mut RawFnBuilder, entry_addr: u32, key_heap: u32, val_heap: u32, rc_fn: u32) {
  fb.op(Instruction::LocalGet(key_heap));
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::LocalGet(entry_addr));
  fb.op(Instruction::I32Load(mem_i32(0)));
  fb.op(Instruction::Call(rc_fn));
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(val_heap));
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::LocalGet(entry_addr));
  fb.op(Instruction::I32Load(mem_i32(8)));
  fb.op(Instruction::Call(rc_fn));
  fb.op(Instruction::End);
}

/// Calls `FN_RC_DUP` on every entry in `[base_addr, base_addr + count * entry_bytes)`, optionally skipping `skip_idx` (`-1` for none).
#[allow(clippy::too_many_arguments)]
fn emit_dup_entries_range(
  fb: &mut RawFnBuilder,
  base_addr: u32,
  count: u32,
  entry_bytes: u32,
  key_heap: u32,
  val_heap: u32,
  skip_idx: Option<u32>,
  i_tmp: u32,
  ep_tmp: u32,
) {
  fb.op(Instruction::LocalGet(key_heap));
  fb.op(Instruction::LocalGet(val_heap));
  fb.op(Instruction::I32Or);
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::LocalSet(i_tmp));
    fb.op(Instruction::Block(BlockType::Empty));
    fb.op(Instruction::Loop(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(i_tmp));
      fb.op(Instruction::LocalGet(count));
      fb.op(Instruction::I32GeU);
      fb.op(Instruction::BrIf(1));

      if let Some(skip) = skip_idx {
        fb.op(Instruction::LocalGet(i_tmp));
        fb.op(Instruction::LocalGet(skip));
        fb.op(Instruction::I32Ne);
        fb.op(Instruction::If(BlockType::Empty));
      }

      fb.op(Instruction::LocalGet(base_addr));
      fb.op(Instruction::LocalGet(i_tmp));
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::I32Mul);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalSet(ep_tmp));
      emit_entry_rc_op(fb, ep_tmp, key_heap, val_heap, FN_RC_DUP);

      if skip_idx.is_some() {
        fb.op(Instruction::End);
      }

      fb.inc_i32(i_tmp);
      fb.op(Instruction::Br(0));
    }
    fb.op(Instruction::End);
    fb.op(Instruction::End);
  }
  fb.op(Instruction::End);
}

/// Calls `FN_RC_DUP` on every `i32` child pointer in `[children_base, children_base + count * 4)`, optionally skipping `skip_idx`.
fn emit_dup_children_range(fb: &mut RawFnBuilder, children_base: u32, count: u32, skip_idx: Option<u32>, i_tmp: u32) {
  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::LocalSet(i_tmp));
  fb.op(Instruction::Block(BlockType::Empty));
  fb.op(Instruction::Loop(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(i_tmp));
    fb.op(Instruction::LocalGet(count));
    fb.op(Instruction::I32GeU);
    fb.op(Instruction::BrIf(1));

    if let Some(skip) = skip_idx {
      fb.op(Instruction::LocalGet(i_tmp));
      fb.op(Instruction::LocalGet(skip));
      fb.op(Instruction::I32Ne);
      fb.op(Instruction::If(BlockType::Empty));
    }

    fb.op(Instruction::LocalGet(children_base));
    fb.op(Instruction::LocalGet(i_tmp));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::I32Load(mem_i32(0)));
    fb.op(Instruction::Call(FN_RC_DUP));

    if skip_idx.is_some() {
      fb.op(Instruction::End);
    }

    fb.inc_i32(i_tmp);
    fb.op(Instruction::Br(0));
  }
  fb.op(Instruction::End);
  fb.op(Instruction::End);
}

/// `$hamt_val_eq(a_bits: i64, mode_a: i32, b_bits: i64, mode_b: i32) -> i32`:
/// Non-consuming equality across scalar `f64`, scalar `i32` (`Bool`, `Tag`, `Nil`, `Unit`),
/// heap `String`/`Symbol`/`Buffer`, general heap pointers, and scalar-vs-`DESC_ANY` boxed scalars.
pub(in crate::perceus_codegen) fn build_rt_hamt_val_eq(registry: &TypeRegistry) -> Function {
  // Params: 0=a_bits (i64), 1=mode_a (i32), 2=b_bits (i64), 3=mode_b (i32)
  let mut fb = RawFnBuilder::new(4);
  let a_bits = 0u32;
  let mode_a = 1u32;
  let b_bits = 2u32;
  let mode_b = 3u32;

  let fa = fb.alloc_f64();
  let fb_val = fb.alloc_f64();
  let s_bits = fb.alloc_i64();
  let s_mode = fb.alloc_i32();
  let h_ptr = fb.alloc_i32();
  let any_tid = fb.alloc_i32();
  let pa = fb.alloc_i32();
  let pb = fb.alloc_i32();

  // Both heap-managed (`mode >= HAMT_MODE_STR`)
  fb.op(Instruction::LocalGet(mode_a));
  fb.op(Instruction::I32Const(HAMT_MODE_STR));
  fb.op(Instruction::I32GeU);
  fb.op(Instruction::LocalGet(mode_b));
  fb.op(Instruction::I32Const(HAMT_MODE_STR));
  fb.op(Instruction::I32GeU);
  fb.op(Instruction::I32And);
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(mode_a));
    fb.op(Instruction::I32Const(HAMT_MODE_STR));
    fb.op(Instruction::I32Eq);
    fb.op(Instruction::LocalGet(mode_b));
    fb.op(Instruction::I32Const(HAMT_MODE_STR));
    fb.op(Instruction::I32Eq);
    fb.op(Instruction::I32And);
    fb.op(Instruction::If(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(a_bits));
      fb.op(Instruction::I32WrapI64);
      fb.op(Instruction::LocalTee(pa));
      fb.op(Instruction::LocalGet(b_bits));
      fb.op(Instruction::I32WrapI64);
      fb.op(Instruction::LocalTee(pb));
      fb.op(Instruction::I32Eq);
      fb.op(Instruction::If(BlockType::Empty));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::Return);
      fb.op(Instruction::End);

      fb.op(Instruction::LocalGet(pa));
      fb.op(Instruction::I32Eqz);
      fb.op(Instruction::LocalGet(pb));
      fb.op(Instruction::I32Eqz);
      fb.op(Instruction::I32Or);
      fb.op(Instruction::If(BlockType::Empty));
      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::Return);
      fb.op(Instruction::End);

      fb.op(Instruction::LocalGet(pa));
      fb.op(Instruction::I32Load(mem_i32(4)));
      fb.op(Instruction::I32Const(0xFFFF));
      fb.op(Instruction::I32And);
      fb.op(Instruction::LocalGet(pb));
      fb.op(Instruction::I32Load(mem_i32(4)));
      fb.op(Instruction::I32Const(0xFFFF));
      fb.op(Instruction::I32And);
      fb.op(Instruction::I32Ne);
      fb.op(Instruction::If(BlockType::Empty));
      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::Return);
      fb.op(Instruction::End);

      fb.op(Instruction::LocalGet(pa));
      fb.op(Instruction::LocalGet(pb));
      fb.op(Instruction::Call(FN_STR_EQ_BORROW));
      fb.op(Instruction::Return);
    }
    fb.op(Instruction::End);

    fb.op(Instruction::LocalGet(a_bits));
    fb.op(Instruction::I32WrapI64);
    fb.op(Instruction::LocalGet(b_bits));
    fb.op(Instruction::I32WrapI64);
    fb.op(Instruction::Call(FN_DISPATCH_EQ_BORROW));
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  // Both scalar (`mode_a < HAMT_MODE_STR && mode_b < HAMT_MODE_STR`)
  fb.op(Instruction::LocalGet(mode_a));
  fb.op(Instruction::I32Const(HAMT_MODE_STR));
  fb.op(Instruction::I32LtU);
  fb.op(Instruction::LocalGet(mode_b));
  fb.op(Instruction::I32Const(HAMT_MODE_STR));
  fb.op(Instruction::I32LtU);
  fb.op(Instruction::I32And);
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(mode_a));
    fb.op(Instruction::LocalGet(mode_b));
    fb.op(Instruction::I32Ne);
    fb.op(Instruction::If(BlockType::Empty));
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::Return);
    fb.op(Instruction::End);

    fb.op(Instruction::LocalGet(mode_a));
    fb.op(Instruction::I32Eqz); // HAMT_MODE_F64 == 0
    fb.op(Instruction::If(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(a_bits));
      fb.op(Instruction::F64ReinterpretI64);
      fb.op(Instruction::LocalTee(fa));
      fb.op(Instruction::LocalGet(b_bits));
      fb.op(Instruction::F64ReinterpretI64);
      fb.op(Instruction::LocalTee(fb_val));
      fb.op(Instruction::F64Eq);

      fb.op(Instruction::LocalGet(fa));
      fb.op(Instruction::LocalGet(fa));
      fb.op(Instruction::F64Ne);
      fb.op(Instruction::LocalGet(fb_val));
      fb.op(Instruction::LocalGet(fb_val));
      fb.op(Instruction::F64Ne);
      fb.op(Instruction::I32And);
      fb.op(Instruction::I32Or);
      fb.op(Instruction::Return);
    }
    fb.op(Instruction::End);

    fb.op(Instruction::LocalGet(a_bits));
    fb.op(Instruction::I32WrapI64);
    fb.op(Instruction::LocalGet(b_bits));
    fb.op(Instruction::I32WrapI64);
    fb.op(Instruction::I32Eq);
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  // Mixed scalar vs heap: check if the heap pointer is a `DESC_ANY` box of the matching scalar kind.
  fb.op(Instruction::LocalGet(mode_a));
  fb.op(Instruction::I32Const(HAMT_MODE_STR));
  fb.op(Instruction::I32LtU);
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(a_bits));
    fb.op(Instruction::LocalSet(s_bits));
    fb.op(Instruction::LocalGet(mode_a));
    fb.op(Instruction::LocalSet(s_mode));
    fb.op(Instruction::LocalGet(b_bits));
    fb.op(Instruction::I32WrapI64);
    fb.op(Instruction::LocalSet(h_ptr));
  }
  fb.op(Instruction::Else);
  {
    fb.op(Instruction::LocalGet(b_bits));
    fb.op(Instruction::LocalSet(s_bits));
    fb.op(Instruction::LocalGet(mode_b));
    fb.op(Instruction::LocalSet(s_mode));
    fb.op(Instruction::LocalGet(a_bits));
    fb.op(Instruction::I32WrapI64);
    fb.op(Instruction::LocalSet(h_ptr));
  }
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(h_ptr));
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(h_ptr));
    fb.op(Instruction::I32Load(mem_i32(4)));
    fb.op(Instruction::I32Const(0xFFFF));
    fb.op(Instruction::I32And);
    fb.op(Instruction::I32Const(DESC_ANY));
    fb.op(Instruction::I32Eq);
    fb.op(Instruction::If(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(h_ptr));
      fb.op(Instruction::I32Load(mem_i32(8)));
      fb.op(Instruction::LocalSet(any_tid));

      for (mode_k, any_key, is_f64) in [
        (HAMT_MODE_F64, "number", true),
        (HAMT_MODE_BOOL, "bool", false),
        (HAMT_MODE_TAG, "tag", false),
        (HAMT_MODE_NIL, "nil", false),
        (HAMT_MODE_UNIT, "unit", false),
      ] {
        if let Some(&tid) = registry.any_type_ids.get(any_key) {
          fb.op(Instruction::LocalGet(s_mode));
          fb.op(Instruction::I32Const(mode_k));
          fb.op(Instruction::I32Eq);
          fb.op(Instruction::LocalGet(any_tid));
          fb.op(Instruction::I32Const(tid));
          fb.op(Instruction::I32Eq);
          fb.op(Instruction::I32And);
          fb.op(Instruction::If(BlockType::Empty));
          if is_f64 {
            fb.op(Instruction::LocalGet(s_bits));
            fb.op(Instruction::F64ReinterpretI64);
            fb.op(Instruction::LocalTee(fa));
            fb.op(Instruction::LocalGet(h_ptr));
            fb.op(Instruction::F64Load(mem_f64(16)));
            fb.op(Instruction::LocalTee(fb_val));
            fb.op(Instruction::F64Eq);

            fb.op(Instruction::LocalGet(fa));
            fb.op(Instruction::LocalGet(fa));
            fb.op(Instruction::F64Ne);
            fb.op(Instruction::LocalGet(fb_val));
            fb.op(Instruction::LocalGet(fb_val));
            fb.op(Instruction::F64Ne);
            fb.op(Instruction::I32And);
            fb.op(Instruction::I32Or);
          } else {
            fb.op(Instruction::LocalGet(s_bits));
            fb.op(Instruction::I32WrapI64);
            fb.op(Instruction::LocalGet(h_ptr));
            fb.op(Instruction::I32Load(mem_i32(16)));
            fb.op(Instruction::I32Eq);
          }
          fb.op(Instruction::Return);
          fb.op(Instruction::End);
        }
      }
    }
    fb.op(Instruction::End);
  }
  fb.op(Instruction::End);

  fb.op(Instruction::I32Const(0));
  fb.finish()
}

/// `$hamt_val_hash(bits: i64, mode: i32) -> i32`:
/// Non-consuming deterministic 32-bit structural hash matching `emit_borrowed_hash`.
pub(in crate::perceus_codegen) fn build_rt_hamt_val_hash() -> Function {
  // Params: 0=bits (i64), 1=mode (i32)
  let mut fb = RawFnBuilder::new(2);
  let bits = 0u32;
  let mode = 1u32;
  let fv = fb.alloc_f64();
  let nbits = fb.alloc_i64();
  let h = fb.alloc_i32();

  fb.op(Instruction::LocalGet(mode));
  fb.op(Instruction::I32Eqz); // HAMT_MODE_F64 == 0
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(bits));
    fb.op(Instruction::F64ReinterpretI64);
    fb.op(Instruction::LocalSet(fv));

    fb.op(Instruction::I64Const(0x7ff8_0000_0000_0000u64 as i64));
    fb.op(Instruction::LocalGet(fv));
    fb.op(Instruction::F64Const(Ieee64::from(0.0)));
    fb.op(Instruction::F64Add);
    fb.op(Instruction::I64ReinterpretF64);
    fb.op(Instruction::LocalGet(fv));
    fb.op(Instruction::LocalGet(fv));
    fb.op(Instruction::F64Ne);
    fb.op(Instruction::Select);
    fb.op(Instruction::LocalTee(nbits));
    fb.op(Instruction::I32WrapI64);
    fb.op(Instruction::LocalGet(nbits));
    fb.op(Instruction::I64Const(32));
    fb.op(Instruction::I64ShrU);
    fb.op(Instruction::I32WrapI64);
    fb.op(Instruction::I32Const(0x9E37_79B9u32 as i32));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Xor);
    fb.op(Instruction::LocalTee(h));
    fb.op(Instruction::LocalGet(h));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32ShrU);
    fb.op(Instruction::I32Xor);
    fb.op(Instruction::I32Const(0x85EB_CA6Bu32 as i32));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::LocalTee(h));
    fb.op(Instruction::LocalGet(h));
    fb.op(Instruction::I32Const(13));
    fb.op(Instruction::I32ShrU);
    fb.op(Instruction::I32Xor);
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(mode));
  fb.op(Instruction::I32Const(HAMT_MODE_STR));
  fb.op(Instruction::I32LtU);
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(bits));
    fb.op(Instruction::I32WrapI64);
    fb.op(Instruction::I32Const(0x9E37_79B9u32 as i32));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::LocalGet(mode));
    fb.op(Instruction::I32Const(0x1111_1111));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Xor);
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(bits));
  fb.op(Instruction::I32WrapI64);
  fb.op(Instruction::Call(FN_DISPATCH_HASH_BORROW));
  fb.finish()
}

/// `$hamt_find_entry(root_ptr: i32, is_map: i32, key_bits: i64, hash: i32, key_mode: i32) -> i32`:
/// Iterative 32-way HAMT lookup returning the inline entry pointer (`!= 0`) or `0` when absent.
pub(in crate::perceus_codegen) fn build_rt_hamt_find_entry() -> Function {
  // Params: 0=node (i32), 1=is_map (i32), 2=key_bits (i64), 3=hash (i32), 4=key_mode (i32)
  let mut fb = RawFnBuilder::new(5);
  let node = 0u32;
  let is_map = 1u32;
  let key_bits = 2u32;
  let hash = 3u32;
  let key_mode = 4u32;

  let shift = fb.alloc_i32();
  let entry_bytes = fb.alloc_i32();
  let hash_off = fb.alloc_i32();
  let desc = fb.alloc_i32();
  let count = fb.alloc_i32();
  let idx = fb.alloc_i32();
  let ep = fb.alloc_i32();
  let bit = fb.alloc_i32();
  let data_map = fb.alloc_i32();
  let node_map = fb.alloc_i32();

  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  fb.op(Instruction::I32Const(24));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::LocalGet(is_map));
  fb.op(Instruction::Select);
  fb.op(Instruction::LocalSet(entry_bytes));

  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Const(8));
  fb.op(Instruction::LocalGet(is_map));
  fb.op(Instruction::Select);
  fb.op(Instruction::LocalSet(hash_off));

  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::LocalSet(shift));

  fb.op(Instruction::Block(BlockType::Empty));
  fb.op(Instruction::Loop(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Load(mem_i32(4)));
    fb.op(Instruction::I32Const(0xFFFF));
    fb.op(Instruction::I32And);
    fb.op(Instruction::LocalTee(desc));
    fb.op(Instruction::I32Const(DESC_HAMT_COLL_SET_SCALAR));
    fb.op(Instruction::I32GeU);
    fb.op(Instruction::If(BlockType::Empty));
    {
      // Collision leaf node
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::I32Load(mem_i32(8)));
      fb.op(Instruction::LocalGet(hash));
      fb.op(Instruction::I32Ne);
      fb.op(Instruction::If(BlockType::Empty));
      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::Return);
      fb.op(Instruction::End);

      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::I32Load(mem_i32(12)));
      fb.op(Instruction::LocalSet(count));
      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::LocalSet(idx));

      fb.op(Instruction::Block(BlockType::Empty));
      fb.op(Instruction::Loop(BlockType::Empty));
      {
        fb.op(Instruction::LocalGet(idx));
        fb.op(Instruction::LocalGet(count));
        fb.op(Instruction::I32GeU);
        fb.op(Instruction::BrIf(1));

        fb.op(Instruction::LocalGet(node));
        fb.op(Instruction::I32Const(16));
        fb.op(Instruction::I32Add);
        fb.op(Instruction::LocalGet(idx));
        fb.op(Instruction::LocalGet(entry_bytes));
        fb.op(Instruction::I32Mul);
        fb.op(Instruction::I32Add);
        fb.op(Instruction::LocalTee(ep));
        fb.op(Instruction::I64Load(mem_i64(0)));

        fb.op(Instruction::LocalGet(ep));
        fb.op(Instruction::LocalGet(hash_off));
        fb.op(Instruction::I32Add);
        fb.op(Instruction::I32Load(mem_i32(4)));
        fb.op(Instruction::I32Const(0xFF));
        fb.op(Instruction::I32And);

        fb.op(Instruction::LocalGet(key_bits));
        fb.op(Instruction::LocalGet(key_mode));
        fb.op(Instruction::Call(FN_HAMT_VAL_EQ));
        fb.op(Instruction::If(BlockType::Empty));
        fb.op(Instruction::LocalGet(ep));
        fb.op(Instruction::Return);
        fb.op(Instruction::End);

        fb.inc_i32(idx);
        fb.op(Instruction::Br(0));
      }
      fb.op(Instruction::End);
      fb.op(Instruction::End);

      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::Return);
    }
    fb.op(Instruction::End);

    // Bitmap node: bit = 1 << ((hash >>> shift) & 31)
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::LocalGet(hash));
    fb.op(Instruction::LocalGet(shift));
    fb.op(Instruction::I32ShrU);
    fb.op(Instruction::I32Const(31));
    fb.op(Instruction::I32And);
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::LocalSet(bit));

    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Load(mem_i32(8)));
    fb.op(Instruction::LocalTee(data_map));
    fb.op(Instruction::LocalGet(bit));
    fb.op(Instruction::I32And);
    fb.op(Instruction::If(BlockType::Empty));
    {
      // idx = popcnt(data_map & (bit - 1))
      fb.op(Instruction::LocalGet(data_map));
      fb.op(Instruction::LocalGet(bit));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Sub);
      fb.op(Instruction::I32And);
      fb.op(Instruction::I32Popcnt);
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::I32Mul);
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::I32Const(16));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalTee(ep));

      fb.op(Instruction::LocalGet(hash_off));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::I32Load(mem_i32(0)));
      fb.op(Instruction::LocalGet(hash));
      fb.op(Instruction::I32Eq);
      fb.op(Instruction::If(BlockType::Empty));
      {
        fb.op(Instruction::LocalGet(ep));
        fb.op(Instruction::I64Load(mem_i64(0)));
        fb.op(Instruction::LocalGet(ep));
        fb.op(Instruction::LocalGet(hash_off));
        fb.op(Instruction::I32Add);
        fb.op(Instruction::I32Load(mem_i32(4)));
        fb.op(Instruction::I32Const(0xFF));
        fb.op(Instruction::I32And);
        fb.op(Instruction::LocalGet(key_bits));
        fb.op(Instruction::LocalGet(key_mode));
        fb.op(Instruction::Call(FN_HAMT_VAL_EQ));
        fb.op(Instruction::If(BlockType::Empty));
        fb.op(Instruction::LocalGet(ep));
        fb.op(Instruction::Return);
        fb.op(Instruction::End);
      }
      fb.op(Instruction::End);

      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::Return);
    }
    fb.op(Instruction::End);

    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Load(mem_i32(12)));
    fb.op(Instruction::LocalTee(node_map));
    fb.op(Instruction::LocalGet(bit));
    fb.op(Instruction::I32And);
    fb.op(Instruction::If(BlockType::Empty));
    {
      // child_addr = node + 16 + popcnt(data_map) * entry_bytes + popcnt(node_map & (bit - 1)) * 4
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::I32Const(16));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(data_map));
      fb.op(Instruction::I32Popcnt);
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::I32Mul);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(node_map));
      fb.op(Instruction::LocalGet(bit));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Sub);
      fb.op(Instruction::I32And);
      fb.op(Instruction::I32Popcnt);
      fb.op(Instruction::I32Const(2));
      fb.op(Instruction::I32Shl);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::I32Load(mem_i32(0)));
      fb.op(Instruction::LocalSet(node));

      fb.op(Instruction::LocalGet(shift));
      fb.op(Instruction::I32Const(5));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalSet(shift));
      fb.op(Instruction::Br(1));
    }
    fb.op(Instruction::End);
  }
  fb.op(Instruction::End);
  fb.op(Instruction::End);

  fb.op(Instruction::I32Const(0));
  fb.finish()
}

/// `$hamt_map_get(map_ptr: i32, key_bits: i64, hash: i32, key_mode: i32) -> i32`:
/// Non-consuming `Map` lookup returning the 24-byte entry pointer (`val` at `+8`) or `0`.
pub(in crate::perceus_codegen) fn build_rt_hamt_map_get() -> Function {
  // Params: 0=map_ptr (i32), 1=key_bits (i64), 2=hash (i32), 3=key_mode (i32)
  let mut fb = RawFnBuilder::new(4);
  fb.op(Instruction::LocalGet(0));
  fb.op(Instruction::I32Load(mem_i32(12)));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::LocalGet(1));
  fb.op(Instruction::LocalGet(2));
  fb.op(Instruction::LocalGet(3));
  fb.op(Instruction::Call(FN_HAMT_FIND_ENTRY));
  fb.finish()
}

/// `$hamt_set_contains(set_ptr: i32, elem_bits: i64, hash: i32, key_mode: i32) -> i32`:
/// Non-consuming `Set` membership probe returning `1` if present, else `0`.
pub(in crate::perceus_codegen) fn build_rt_hamt_set_contains() -> Function {
  // Params: 0=set_ptr (i32), 1=elem_bits (i64), 2=hash (i32), 3=key_mode (i32)
  let mut fb = RawFnBuilder::new(4);
  fb.op(Instruction::LocalGet(0));
  fb.op(Instruction::I32Load(mem_i32(12)));
  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::LocalGet(1));
  fb.op(Instruction::LocalGet(2));
  fb.op(Instruction::LocalGet(3));
  fb.op(Instruction::Call(FN_HAMT_FIND_ENTRY));
  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::I32Ne);
  fb.finish()
}

/// `$hamt_put_two(outer_desc: i32, shift: i32, k1: i64, v1: i64, h1: i32, f1: i32, k2: i64, v2: i64, h2: i32, f2: i32) -> i32`:
/// Allocates a new HAMT sub-tree at `shift` (`5..=35`) transferring ownership of two distinct entries.
pub(in crate::perceus_codegen) fn build_rt_hamt_put_two() -> Function {
  // Params: 0=outer_desc, 1=shift, 2=k1(i64), 3=v1(i64), 4=h1, 5=f1, 6=k2(i64), 7=v2(i64), 8=h2, 9=f2
  let mut fb = RawFnBuilder::new(10);
  let outer_desc = 0u32;
  let shift = 1u32;
  let k1 = 2u32;
  let v1 = 3u32;
  let h1 = 4u32;
  let f1 = 5u32;
  let k2 = 6u32;
  let v2 = 7u32;
  let h2 = 8u32;
  let f2 = 9u32;

  let is_map = fb.alloc_i32();
  let entry_bytes = fb.alloc_i32();
  let desc = fb.alloc_i32();
  let bytes = fb.alloc_i32();
  let dst = fb.alloc_i32();
  let ep = fb.alloc_i32();
  let idx1 = fb.alloc_i32();
  let idx2 = fb.alloc_i32();
  let child = fb.alloc_i32();

  fb.op(Instruction::LocalGet(outer_desc));
  fb.op(Instruction::I32Const(DESC_MAP_SS));
  fb.op(Instruction::I32GeU);
  fb.op(Instruction::LocalTee(is_map));
  fb.op(Instruction::If(BlockType::Result(ValType::I32)));
  fb.op(Instruction::I32Const(24));
  fb.op(Instruction::Else);
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::End);
  fb.op(Instruction::LocalSet(entry_bytes));

  // Depth 7 (`shift >= 35`): 2-entry hash-collision leaf node.
  fb.op(Instruction::LocalGet(shift));
  fb.op(Instruction::I32Const(35));
  fb.op(Instruction::I32GeU);
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(outer_desc));
    fb.op(Instruction::I32Const(HAMT_COLL_DESC_OFFSET));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(desc));

    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(bytes));

    emit_alloc_typed(&mut fb, bytes, desc, dst);

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::LocalGet(h1));
    fb.op(Instruction::I32Store(mem_i32(8)));

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Store(mem_i32(12)));

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(ep));
    emit_write_entry(&mut fb, ep, is_map, k1, v1, h1, f1);

    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(ep));
    emit_write_entry(&mut fb, ep, is_map, k2, v2, h2, f2);

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(outer_desc));
  fb.op(Instruction::I32Const(HAMT_BITMAP_DESC_OFFSET));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalSet(desc));

  fb.op(Instruction::LocalGet(h1));
  fb.op(Instruction::LocalGet(shift));
  fb.op(Instruction::I32ShrU);
  fb.op(Instruction::I32Const(31));
  fb.op(Instruction::I32And);
  fb.op(Instruction::LocalSet(idx1));

  fb.op(Instruction::LocalGet(h2));
  fb.op(Instruction::LocalGet(shift));
  fb.op(Instruction::I32ShrU);
  fb.op(Instruction::I32Const(31));
  fb.op(Instruction::I32And);
  fb.op(Instruction::LocalTee(idx2));

  fb.op(Instruction::LocalGet(idx1));
  fb.op(Instruction::I32Eq);
  fb.op(Instruction::If(BlockType::Empty));
  {
    // Both entries still collide at `shift`: push down to `shift + 5` inside a 1-child bitmap node (24 bytes).
    fb.op(Instruction::LocalGet(outer_desc));
    fb.op(Instruction::LocalGet(shift));
    fb.op(Instruction::I32Const(5));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(k1));
    fb.op(Instruction::LocalGet(v1));
    fb.op(Instruction::LocalGet(h1));
    fb.op(Instruction::LocalGet(f1));
    fb.op(Instruction::LocalGet(k2));
    fb.op(Instruction::LocalGet(v2));
    fb.op(Instruction::LocalGet(h2));
    fb.op(Instruction::LocalGet(f2));
    fb.op(Instruction::Call(FN_HAMT_PUT_TWO));
    fb.op(Instruction::LocalSet(child));

    fb.op(Instruction::I32Const(24));
    fb.op(Instruction::LocalSet(bytes));
    emit_alloc_typed(&mut fb, bytes, desc, dst);

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::I32Store(mem_i32(8))); // data_map = 0

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::LocalGet(idx1));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Store(mem_i32(12))); // node_map = 1 << idx1

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::LocalGet(child));
    fb.op(Instruction::I32Store(mem_i32(16)));

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  // Distinct 5-bit indices at `shift`: allocate 2-entry bitmap node in ascending bit order.
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalSet(bytes));
  emit_alloc_typed(&mut fb, bytes, desc, dst);

  fb.op(Instruction::LocalGet(dst));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::LocalGet(idx1));
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::LocalGet(idx2));
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::I32Or);
  fb.op(Instruction::I32Store(mem_i32(8))); // data_map

  fb.op(Instruction::LocalGet(dst));
  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::I32Store(mem_i32(12))); // node_map = 0

  fb.op(Instruction::LocalGet(idx1));
  fb.op(Instruction::LocalGet(idx2));
  fb.op(Instruction::I32LtU);
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(ep));
    emit_write_entry(&mut fb, ep, is_map, k1, v1, h1, f1);

    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(ep));
    emit_write_entry(&mut fb, ep, is_map, k2, v2, h2, f2);
  }
  fb.op(Instruction::Else);
  {
    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(ep));
    emit_write_entry(&mut fb, ep, is_map, k2, v2, h2, f2);

    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(ep));
    emit_write_entry(&mut fb, ep, is_map, k1, v1, h1, f1);
  }
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(dst));
  fb.finish()
}

/// `$hamt_put_node(node: i32, outer_desc: i32, shift: i32, count_reuse: i32, key_bits: i64, val_bits: i64, hash: i32, flags: i32) -> (i32, i32)`:
/// Consumes 1 owned RC reference to `node`, `key_bits`, and `val_bits`; performs Perceus `rc == 1`
/// in-place mutation/resize or `rc > 1` `O(log32 N)` path-copy; returns `(new_node_ptr, added_delta)`.
pub(in crate::perceus_codegen) fn build_rt_hamt_put_node() -> Function {
  // Params: 0=node, 1=outer_desc, 2=shift, 3=count_reuse, 4=key_bits(i64), 5=val_bits(i64), 6=hash, 7=flags
  let mut fb = RawFnBuilder::new(8);
  let node = 0u32;
  let outer_desc = 1u32;
  let shift = 2u32;
  let count_reuse = 3u32;
  let key_bits = 4u32;
  let val_bits = 5u32;
  let hash = 6u32;
  let flags = 7u32;

  let is_map = fb.alloc_i32();
  let entry_bytes = fb.alloc_i32();
  let key_heap = fb.alloc_i32();
  let val_heap = fb.alloc_i32();
  let unique = fb.alloc_i32();
  let node_desc = fb.alloc_i32();
  let hash_off = fb.alloc_i32();
  let key_mode = fb.alloc_i32();
  let count = fb.alloc_i32();
  let idx = fb.alloc_i32();
  let ep = fb.alloc_i32();
  let dst = fb.alloc_i32();
  let bytes = fb.alloc_i32();
  let i_tmp = fb.alloc_i32();
  let ep2 = fb.alloc_i32();
  let bit = fb.alloc_i32();
  let data_map = fb.alloc_i32();
  let node_map = fb.alloc_i32();
  let data_cnt = fb.alloc_i32();
  let node_cnt = fb.alloc_i32();
  let cidx = fb.alloc_i32();
  let cptr = fb.alloc_i32();
  let new_cptr = fb.alloc_i32();
  let delta = fb.alloc_i32();
  let old_k = fb.alloc_i64();
  let old_v = fb.alloc_i64();
  let old_h = fb.alloc_i32();
  let old_f = fb.alloc_i32();
  let old_cbase = fb.alloc_i32();
  let new_cbase = fb.alloc_i32();
  let bdesc = fb.alloc_i32();

  emit_decode_outer_desc(&mut fb, outer_desc, is_map, entry_bytes, key_heap, val_heap);

  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Const(8));
  fb.op(Instruction::LocalGet(is_map));
  fb.op(Instruction::Select);
  fb.op(Instruction::LocalSet(hash_off));

  fb.op(Instruction::LocalGet(flags));
  fb.op(Instruction::I32Const(0xFF));
  fb.op(Instruction::I32And);
  fb.op(Instruction::LocalSet(key_mode));

  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Load(mem_i32(0)));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Eq);
  fb.op(Instruction::LocalSet(unique));

  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Load(mem_i32(4)));
  fb.op(Instruction::I32Const(0xFFFF));
  fb.op(Instruction::I32And);
  fb.op(Instruction::LocalTee(node_desc));
  fb.op(Instruction::I32Const(DESC_HAMT_COLL_SET_SCALAR));
  fb.op(Instruction::I32GeU);
  fb.op(Instruction::If(BlockType::Empty));
  {
    // --- Collision Leaf Node (`shift == 35`) ---
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Load(mem_i32(12)));
    fb.op(Instruction::LocalSet(count));
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::LocalSet(idx));

    fb.op(Instruction::Block(BlockType::Empty));
    fb.op(Instruction::Loop(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(idx));
      fb.op(Instruction::LocalGet(count));
      fb.op(Instruction::I32GeU);
      fb.op(Instruction::BrIf(1));

      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::I32Const(16));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(idx));
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::I32Mul);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalTee(ep));
      fb.op(Instruction::I64Load(mem_i64(0)));

      fb.op(Instruction::LocalGet(ep));
      fb.op(Instruction::LocalGet(hash_off));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::I32Load(mem_i32(4)));
      fb.op(Instruction::I32Const(0xFF));
      fb.op(Instruction::I32And);

      fb.op(Instruction::LocalGet(key_bits));
      fb.op(Instruction::LocalGet(key_mode));
      fb.op(Instruction::Call(FN_HAMT_VAL_EQ));
      fb.op(Instruction::If(BlockType::Empty));
      {
        // Key already exists at `idx` in collision bucket!
        fb.op(Instruction::LocalGet(is_map));
        fb.op(Instruction::I32Eqz);
        fb.op(Instruction::If(BlockType::Empty));
        {
          // Set: drop incoming duplicate element if heap, return `(node, 0)` unchanged!
          fb.op(Instruction::LocalGet(key_heap));
          fb.op(Instruction::If(BlockType::Empty));
          fb.op(Instruction::LocalGet(key_bits));
          fb.op(Instruction::I32WrapI64);
          fb.op(Instruction::Call(FN_RC_DROP));
          fb.op(Instruction::End);
          fb.op(Instruction::LocalGet(node));
          fb.op(Instruction::I32Const(0));
          fb.op(Instruction::Return);
        }
        fb.op(Instruction::End);

        // Map overwrite in collision bucket
        fb.op(Instruction::LocalGet(unique));
        fb.op(Instruction::If(BlockType::Empty));
        {
          emit_entry_rc_op(&mut fb, ep, key_heap, val_heap, FN_RC_DROP);
          emit_write_entry(&mut fb, ep, is_map, key_bits, val_bits, hash, flags);
          fb.op(Instruction::LocalGet(count_reuse));
          fb.op(Instruction::If(BlockType::Empty));
          fb.op(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
          fb.op(Instruction::I32Const(1));
          fb.op(Instruction::I32Add);
          fb.op(Instruction::GlobalSet(GLOBAL_REUSE_HITS));
          fb.op(Instruction::End);
          fb.op(Instruction::LocalGet(node));
          fb.op(Instruction::I32Const(0));
          fb.op(Instruction::Return);
        }
        fb.op(Instruction::End);

        // Shared collision bucket overwrite: clone bucket, overwrite `idx`, dup others, drop `node`.
        fb.op(Instruction::I32Const(16));
        fb.op(Instruction::LocalGet(count));
        fb.op(Instruction::LocalGet(entry_bytes));
        fb.op(Instruction::I32Mul);
        fb.op(Instruction::I32Add);
        fb.op(Instruction::LocalSet(bytes));
        emit_alloc_typed(&mut fb, bytes, node_desc, dst);

        fb.op(Instruction::LocalGet(dst));
        fb.op(Instruction::I32Const(8));
        fb.op(Instruction::I32Add);
        fb.op(Instruction::LocalGet(node));
        fb.op(Instruction::I32Const(8));
        fb.op(Instruction::I32Add);
        fb.op(Instruction::LocalGet(bytes));
        fb.op(Instruction::I32Const(8));
        fb.op(Instruction::I32Sub);
        fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

        fb.op(Instruction::LocalGet(dst));
        fb.op(Instruction::I32Const(16));
        fb.op(Instruction::I32Add);
        fb.op(Instruction::LocalTee(new_cbase));
        fb.op(Instruction::LocalGet(idx));
        fb.op(Instruction::LocalGet(entry_bytes));
        fb.op(Instruction::I32Mul);
        fb.op(Instruction::I32Add);
        fb.op(Instruction::LocalSet(ep2));
        emit_write_entry(&mut fb, ep2, is_map, key_bits, val_bits, hash, flags);

        emit_dup_entries_range(&mut fb, new_cbase, count, entry_bytes, key_heap, val_heap, Some(idx), i_tmp, ep2);
        fb.op(Instruction::LocalGet(node));
        fb.op(Instruction::Call(FN_RC_DROP));
        fb.op(Instruction::LocalGet(dst));
        fb.op(Instruction::I32Const(0));
        fb.op(Instruction::Return);
      }
      fb.op(Instruction::End);

      fb.inc_i32(idx);
      fb.op(Instruction::Br(0));
    }
    fb.op(Instruction::End);
    fb.op(Instruction::End);

    // Key not in collision bucket: append at `count` (`new_count = count + 1`).
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::LocalGet(count));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(bytes));
    emit_alloc_typed(&mut fb, bytes, node_desc, dst);

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::LocalGet(hash));
    fb.op(Instruction::I32Store(mem_i32(8)));

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::LocalGet(count));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::I32Store(mem_i32(12)));

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalTee(new_cbase));
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(count));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    fb.op(Instruction::LocalGet(new_cbase));
    fb.op(Instruction::LocalGet(count));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(ep2));
    emit_write_entry(&mut fb, ep2, is_map, key_bits, val_bits, hash, flags);

    fb.op(Instruction::LocalGet(unique));
    fb.op(Instruction::If(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::Call(FN_FREE));
      fb.op(Instruction::LocalGet(count_reuse));
      fb.op(Instruction::If(BlockType::Empty));
      fb.op(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::GlobalSet(GLOBAL_REUSE_HITS));
      fb.op(Instruction::End);
    }
    fb.op(Instruction::Else);
    {
      emit_dup_entries_range(&mut fb, new_cbase, count, entry_bytes, key_heap, val_heap, None, i_tmp, ep2);
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::Call(FN_RC_DROP));
    }
    fb.op(Instruction::End);

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  // --- Bitmap HAMT Node (`shift in 0..=30`) ---
  fb.op(Instruction::LocalGet(outer_desc));
  fb.op(Instruction::I32Const(HAMT_BITMAP_DESC_OFFSET));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalSet(bdesc));

  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::LocalGet(hash));
  fb.op(Instruction::LocalGet(shift));
  fb.op(Instruction::I32ShrU);
  fb.op(Instruction::I32Const(31));
  fb.op(Instruction::I32And);
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::LocalSet(bit));

  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Load(mem_i32(8)));
  fb.op(Instruction::LocalTee(data_map));
  fb.op(Instruction::I32Popcnt);
  fb.op(Instruction::LocalSet(data_cnt));

  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Load(mem_i32(12)));
  fb.op(Instruction::LocalTee(node_map));
  fb.op(Instruction::I32Popcnt);
  fb.op(Instruction::LocalSet(node_cnt));

  // Case 1: `(data_map & bit) != 0` -> inline entry exists at this 5-bit slot
  fb.op(Instruction::LocalGet(data_map));
  fb.op(Instruction::LocalGet(bit));
  fb.op(Instruction::I32And);
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(data_map));
    fb.op(Instruction::LocalGet(bit));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::I32And);
    fb.op(Instruction::I32Popcnt);
    fb.op(Instruction::LocalTee(idx));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(ep));

    emit_read_entry(&mut fb, ep, is_map, old_k, old_v, old_h, old_f);

    // Check if keys match (`old_h == hash && $hamt_val_eq(...)`)
    fb.op(Instruction::LocalGet(old_h));
    fb.op(Instruction::LocalGet(hash));
    fb.op(Instruction::I32Eq);
    fb.op(Instruction::If(BlockType::Result(ValType::I32)));
    {
      fb.op(Instruction::LocalGet(old_k));
      fb.op(Instruction::LocalGet(old_f));
      fb.op(Instruction::I32Const(0xFF));
      fb.op(Instruction::I32And);
      fb.op(Instruction::LocalGet(key_bits));
      fb.op(Instruction::LocalGet(key_mode));
      fb.op(Instruction::Call(FN_HAMT_VAL_EQ));
    }
    fb.op(Instruction::Else);
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::End);

    fb.op(Instruction::If(BlockType::Empty));
    {
      // Equal key!
      fb.op(Instruction::LocalGet(is_map));
      fb.op(Instruction::I32Eqz);
      fb.op(Instruction::If(BlockType::Empty));
      {
        // Set: already present -> drop incoming duplicate if heap, return `(node, 0)`.
        fb.op(Instruction::LocalGet(key_heap));
        fb.op(Instruction::If(BlockType::Empty));
        fb.op(Instruction::LocalGet(key_bits));
        fb.op(Instruction::I32WrapI64);
        fb.op(Instruction::Call(FN_RC_DROP));
        fb.op(Instruction::End);
        fb.op(Instruction::LocalGet(node));
        fb.op(Instruction::I32Const(0));
        fb.op(Instruction::Return);
      }
      fb.op(Instruction::End);

      // Map overwrite!
      fb.op(Instruction::LocalGet(unique));
      fb.op(Instruction::If(BlockType::Empty));
      {
        emit_entry_rc_op(&mut fb, ep, key_heap, val_heap, FN_RC_DROP);
        emit_write_entry(&mut fb, ep, is_map, key_bits, val_bits, hash, flags);
        fb.op(Instruction::LocalGet(count_reuse));
        fb.op(Instruction::If(BlockType::Empty));
        fb.op(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
        fb.op(Instruction::I32Const(1));
        fb.op(Instruction::I32Add);
        fb.op(Instruction::GlobalSet(GLOBAL_REUSE_HITS));
        fb.op(Instruction::End);
        fb.op(Instruction::LocalGet(node));
        fb.op(Instruction::I32Const(0));
        fb.op(Instruction::Return);
      }
      fb.op(Instruction::End);

      // Shared Map node overwrite: clone node, overwrite `idx`, dup other inline entries & all children, drop `node`.
      fb.op(Instruction::I32Const(16));
      fb.op(Instruction::LocalGet(data_cnt));
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::I32Mul);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(node_cnt));
      fb.op(Instruction::I32Const(2));
      fb.op(Instruction::I32Shl);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalSet(bytes));
      emit_alloc_typed(&mut fb, bytes, bdesc, dst);

      fb.op(Instruction::LocalGet(dst));
      fb.op(Instruction::I32Const(8));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::I32Const(8));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(bytes));
      fb.op(Instruction::I32Const(8));
      fb.op(Instruction::I32Sub);
      fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

      fb.op(Instruction::LocalGet(dst));
      fb.op(Instruction::I32Const(16));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalTee(old_cbase));
      fb.op(Instruction::LocalGet(idx));
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::I32Mul);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalSet(ep2));
      emit_write_entry(&mut fb, ep2, is_map, key_bits, val_bits, hash, flags);

      emit_dup_entries_range(&mut fb, old_cbase, data_cnt, entry_bytes, key_heap, val_heap, Some(idx), i_tmp, ep2);
      fb.op(Instruction::LocalGet(old_cbase));
      fb.op(Instruction::LocalGet(data_cnt));
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::I32Mul);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalSet(new_cbase));
      emit_dup_children_range(&mut fb, new_cbase, node_cnt, None, i_tmp);

      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::Call(FN_RC_DROP));
      fb.op(Instruction::LocalGet(dst));
      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::Return);
    }
    fb.op(Instruction::End);

    // Distinct keys colliding on `bit`: split `(old_k, old_v)` and `(key_bits, val_bits)` into a sub-node!
    fb.op(Instruction::LocalGet(unique));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::If(BlockType::Empty));
    {
      // When `node` is shared (`rc > 1`), dup `old_k` and `old_v` before transferring them to `$hamt_put_two`.
      emit_entry_rc_op(&mut fb, ep, key_heap, val_heap, FN_RC_DUP);
    }
    fb.op(Instruction::End);

    fb.op(Instruction::LocalGet(outer_desc));
    fb.op(Instruction::LocalGet(shift));
    fb.op(Instruction::I32Const(5));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(old_k));
    fb.op(Instruction::LocalGet(old_v));
    fb.op(Instruction::LocalGet(old_h));
    fb.op(Instruction::LocalGet(old_f));
    fb.op(Instruction::LocalGet(key_bits));
    fb.op(Instruction::LocalGet(val_bits));
    fb.op(Instruction::LocalGet(hash));
    fb.op(Instruction::LocalGet(flags));
    fb.op(Instruction::Call(FN_HAMT_PUT_TWO));
    fb.op(Instruction::LocalSet(new_cptr));

    // cidx = popcnt(node_map & (bit - 1))
    fb.op(Instruction::LocalGet(node_map));
    fb.op(Instruction::LocalGet(bit));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::I32And);
    fb.op(Instruction::I32Popcnt);
    fb.op(Instruction::LocalSet(cidx));

    // bytes = 16 + (data_cnt - 1) * entry_bytes + (node_cnt + 1) * 4
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(node_cnt));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(bytes));
    emit_alloc_typed(&mut fb, bytes, bdesc, dst);

    // new_data_map = data_map ^ bit; new_node_map = node_map | bit
    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::LocalGet(data_map));
    fb.op(Instruction::LocalGet(bit));
    fb.op(Instruction::I32Xor);
    fb.op(Instruction::I32Store(mem_i32(8)));

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::LocalGet(node_map));
    fb.op(Instruction::LocalGet(bit));
    fb.op(Instruction::I32Or);
    fb.op(Instruction::I32Store(mem_i32(12)));

    // Copy data entries 0..idx
    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(idx));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    // Copy data entries (idx + 1)..data_cnt
    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(idx));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);

    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Add);

    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::LocalGet(idx));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    // old_cbase = node + 16 + data_cnt * entry_bytes
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(old_cbase));

    // new_cbase = dst + 16 + (data_cnt - 1) * entry_bytes
    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalTee(new_cbase));

    // Copy children 0..cidx
    fb.op(Instruction::LocalGet(old_cbase));
    fb.op(Instruction::LocalGet(cidx));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    // Store new_cptr at cidx
    fb.op(Instruction::LocalGet(new_cbase));
    fb.op(Instruction::LocalGet(cidx));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(new_cptr));
    fb.op(Instruction::I32Store(mem_i32(0)));

    // Copy children cidx..node_cnt
    fb.op(Instruction::LocalGet(new_cbase));
    fb.op(Instruction::LocalGet(cidx));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);

    fb.op(Instruction::LocalGet(old_cbase));
    fb.op(Instruction::LocalGet(cidx));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);

    fb.op(Instruction::LocalGet(node_cnt));
    fb.op(Instruction::LocalGet(cidx));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    fb.op(Instruction::LocalGet(unique));
    fb.op(Instruction::If(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::Call(FN_FREE));
      fb.op(Instruction::LocalGet(count_reuse));
      fb.op(Instruction::If(BlockType::Empty));
      fb.op(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::GlobalSet(GLOBAL_REUSE_HITS));
      fb.op(Instruction::End);
    }
    fb.op(Instruction::Else);
    {
      fb.op(Instruction::LocalGet(dst));
      fb.op(Instruction::I32Const(16));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalSet(old_cbase));
      fb.op(Instruction::LocalGet(data_cnt));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Sub);
      fb.op(Instruction::LocalSet(count));
      emit_dup_entries_range(&mut fb, old_cbase, count, entry_bytes, key_heap, val_heap, None, i_tmp, ep2);
      fb.op(Instruction::LocalGet(node_cnt));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalSet(count));
      emit_dup_children_range(&mut fb, new_cbase, count, Some(cidx), i_tmp);
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::Call(FN_RC_DROP));
    }
    fb.op(Instruction::End);

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  // Case 2: `(node_map & bit) != 0` -> child sub-node exists at this 5-bit slot
  fb.op(Instruction::LocalGet(node_map));
  fb.op(Instruction::LocalGet(bit));
  fb.op(Instruction::I32And);
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(node_map));
    fb.op(Instruction::LocalGet(bit));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::I32And);
    fb.op(Instruction::I32Popcnt);
    fb.op(Instruction::LocalSet(cidx));

    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalTee(old_cbase));
    fb.op(Instruction::LocalGet(cidx));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::I32Load(mem_i32(0)));
    fb.op(Instruction::LocalSet(cptr));

    fb.op(Instruction::LocalGet(unique));
    fb.op(Instruction::If(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(cptr));
      fb.op(Instruction::LocalGet(outer_desc));
      fb.op(Instruction::LocalGet(shift));
      fb.op(Instruction::I32Const(5));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(count_reuse));
      fb.op(Instruction::LocalGet(key_bits));
      fb.op(Instruction::LocalGet(val_bits));
      fb.op(Instruction::LocalGet(hash));
      fb.op(Instruction::LocalGet(flags));
      fb.op(Instruction::Call(FN_HAMT_PUT_NODE));
      fb.op(Instruction::LocalSet(delta));
      fb.op(Instruction::LocalSet(new_cptr));

      fb.op(Instruction::LocalGet(old_cbase));
      fb.op(Instruction::LocalGet(cidx));
      fb.op(Instruction::I32Const(2));
      fb.op(Instruction::I32Shl);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(new_cptr));
      fb.op(Instruction::I32Store(mem_i32(0)));

      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::LocalGet(delta));
      fb.op(Instruction::Return);
    }
    fb.op(Instruction::End);

    // Shared `node` (`rc > 1`): dup `cptr` BEFORE recursing so `cptr` sees `rc >= 2` while `node` still holds its reference!
    fb.op(Instruction::LocalGet(cptr));
    fb.op(Instruction::Call(FN_RC_DUP));

    fb.op(Instruction::LocalGet(cptr));
    fb.op(Instruction::LocalGet(outer_desc));
    fb.op(Instruction::LocalGet(shift));
    fb.op(Instruction::I32Const(5));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(count_reuse));
    fb.op(Instruction::LocalGet(key_bits));
    fb.op(Instruction::LocalGet(val_bits));
    fb.op(Instruction::LocalGet(hash));
    fb.op(Instruction::LocalGet(flags));
    fb.op(Instruction::Call(FN_HAMT_PUT_NODE));
    fb.op(Instruction::LocalSet(delta));
    fb.op(Instruction::LocalTee(new_cptr));

    // If Set `include` was a no-op (`new_cptr == cptr && delta == 0`), drop the extra dup and return `(node, 0)`!
    fb.op(Instruction::LocalGet(cptr));
    fb.op(Instruction::I32Eq);
    fb.op(Instruction::LocalGet(delta));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::I32And);
    fb.op(Instruction::If(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(new_cptr));
      fb.op(Instruction::Call(FN_RC_DROP));
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::Return);
    }
    fb.op(Instruction::End);

    // Path-copy `node`, replace `cidx` with `new_cptr`, dup inline entries and other children, drop `node`.
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(node_cnt));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(bytes));
    emit_alloc_typed(&mut fb, bytes, bdesc, dst);

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(8));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Const(8));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(bytes));
    fb.op(Instruction::I32Const(8));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(old_cbase));
    emit_dup_entries_range(&mut fb, old_cbase, data_cnt, entry_bytes, key_heap, val_heap, None, i_tmp, ep2);

    fb.op(Instruction::LocalGet(old_cbase));
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalTee(new_cbase));
    fb.op(Instruction::LocalGet(cidx));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(new_cptr));
    fb.op(Instruction::I32Store(mem_i32(0)));

    emit_dup_children_range(&mut fb, new_cbase, node_cnt, Some(cidx), i_tmp);
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::Call(FN_RC_DROP));
    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::LocalGet(delta));
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  // Case 3: Neither `data_map` nor `node_map` has `bit` -> insert new inline entry at `idx = popcnt(data_map & (bit - 1))`!
  fb.op(Instruction::LocalGet(data_map));
  fb.op(Instruction::LocalGet(bit));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Sub);
  fb.op(Instruction::I32And);
  fb.op(Instruction::I32Popcnt);
  fb.op(Instruction::LocalSet(idx));

  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::LocalGet(data_cnt));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(node_cnt));
  fb.op(Instruction::I32Const(2));
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalSet(bytes));
  emit_alloc_typed(&mut fb, bytes, bdesc, dst);

  fb.op(Instruction::LocalGet(dst));
  fb.op(Instruction::LocalGet(data_map));
  fb.op(Instruction::LocalGet(bit));
  fb.op(Instruction::I32Or);
  fb.op(Instruction::I32Store(mem_i32(8)));

  fb.op(Instruction::LocalGet(dst));
  fb.op(Instruction::LocalGet(node_map));
  fb.op(Instruction::I32Store(mem_i32(12)));

  // Copy entries 0..idx
  fb.op(Instruction::LocalGet(dst));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(idx));
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

  // Write new entry at idx
  fb.op(Instruction::LocalGet(dst));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(idx));
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalSet(ep2));
  emit_write_entry(&mut fb, ep2, is_map, key_bits, val_bits, hash, flags);

  // Copy entries idx..data_cnt + all node_cnt child pointers in one contiguous slice!
  fb.op(Instruction::LocalGet(ep2));
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Add);

  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(idx));
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::I32Add);

  fb.op(Instruction::LocalGet(data_cnt));
  fb.op(Instruction::LocalGet(idx));
  fb.op(Instruction::I32Sub);
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::LocalGet(node_cnt));
  fb.op(Instruction::I32Const(2));
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::I32Add);
  fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

  fb.op(Instruction::LocalGet(unique));
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::Call(FN_FREE));
    fb.op(Instruction::LocalGet(count_reuse));
    fb.op(Instruction::If(BlockType::Empty));
    fb.op(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::GlobalSet(GLOBAL_REUSE_HITS));
    fb.op(Instruction::End);
  }
  fb.op(Instruction::Else);
  {
    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(old_cbase));
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(count));
    emit_dup_entries_range(&mut fb, old_cbase, count, entry_bytes, key_heap, val_heap, Some(idx), i_tmp, ep2);

    fb.op(Instruction::LocalGet(old_cbase));
    fb.op(Instruction::LocalGet(count));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(new_cbase));
    emit_dup_children_range(&mut fb, new_cbase, node_cnt, None, i_tmp);

    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::Call(FN_RC_DROP));
  }
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(dst));
  fb.op(Instruction::I32Const(1));
  fb.finish()
}

/// Shared outer-root `assoc` / `include` builder.
fn build_rt_hamt_outer_put(is_map_const: bool) -> Function {
  // Map params: 0=coll_ptr, 1=outer_desc, 2=key_bits(i64), 3=val_bits(i64), 4=hash, 5=flags, 6=count_reuse
  // Set params: 0=coll_ptr, 1=outer_desc, 2=elem_bits(i64), 3=hash, 4=flags, 5=count_reuse
  let param_count = if is_map_const { 7 } else { 6 };
  let mut fb = RawFnBuilder::new(param_count);
  let coll_ptr = 0u32;
  let outer_desc = 1u32;
  let key_bits = 2u32;
  let (val_bits, hash, flags, count_reuse) = if is_map_const {
    (3u32, 4u32, 5u32, 6u32)
  } else {
    let v_zero = fb.alloc_i64();
    (v_zero, 3u32, 4u32, 5u32)
  };

  let old_len = fb.alloc_i32();
  let old_root = fb.alloc_i32();
  let unique = fb.alloc_i32();
  let bdesc = fb.alloc_i32();
  let bytes = fb.alloc_i32();
  let new_root = fb.alloc_i32();
  let delta = fb.alloc_i32();
  let ep = fb.alloc_i32();
  let is_map_loc = fb.alloc_i32();
  let out_coll = fb.alloc_i32();
  let eff_desc = fb.alloc_i32();

  fb.op(Instruction::I32Const(i32::from(is_map_const)));
  fb.op(Instruction::LocalSet(is_map_loc));

  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::I32Load(mem_i32(8)));
  fb.op(Instruction::LocalSet(old_len));

  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::I32Load(mem_i32(12)));
  fb.op(Instruction::LocalTee(old_root));

  // When non-empty, preserve the collection's active descriptor; when empty, upgrade to `outer_desc`.
  fb.op(Instruction::If(BlockType::Result(ValType::I32)));
  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::I32Load(mem_i32(4)));
  fb.op(Instruction::I32Const(0xFFFF));
  fb.op(Instruction::I32And);
  fb.op(Instruction::Else);
  fb.op(Instruction::LocalGet(outer_desc));
  fb.op(Instruction::End);
  fb.op(Instruction::LocalSet(eff_desc));

  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::I32Load(mem_i32(0)));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Eq);
  fb.op(Instruction::LocalSet(unique));

  fb.op(Instruction::LocalGet(old_root));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  {
    // Empty Map/Set -> allocate 1-entry root bitmap node.
    fb.op(Instruction::LocalGet(eff_desc));
    fb.op(Instruction::I32Const(HAMT_BITMAP_DESC_OFFSET));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(bdesc));

    fb.op(Instruction::I32Const(if is_map_const { 40 } else { 32 }));
    fb.op(Instruction::LocalSet(bytes));
    emit_alloc_typed(&mut fb, bytes, bdesc, new_root);

    fb.op(Instruction::LocalGet(new_root));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::LocalGet(hash));
    fb.op(Instruction::I32Const(31));
    fb.op(Instruction::I32And);
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Store(mem_i32(8))); // data_map

    fb.op(Instruction::LocalGet(new_root));
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::I32Store(mem_i32(12))); // node_map = 0

    fb.op(Instruction::LocalGet(new_root));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(ep));
    emit_write_entry(&mut fb, ep, is_map_loc, key_bits, val_bits, hash, flags);

    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::LocalSet(delta));
  }
  fb.op(Instruction::Else);
  {
    // Non-empty: if `coll_ptr` is shared (`rc > 1`), `$rc_dup(old_root)` BEFORE calling `$hamt_put_node`
    // so `old_root` and all shared descendants see `rc >= 2` while `coll_ptr` retains its snapshot ref!
    fb.op(Instruction::LocalGet(unique));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::If(BlockType::Empty));
    fb.op(Instruction::LocalGet(old_root));
    fb.op(Instruction::Call(FN_RC_DUP));
    fb.op(Instruction::End);

    fb.op(Instruction::LocalGet(old_root));
    fb.op(Instruction::LocalGet(eff_desc));
    fb.op(Instruction::I32Const(0)); // shift = 0
    fb.op(Instruction::LocalGet(count_reuse));
    fb.op(Instruction::LocalGet(key_bits));
    fb.op(Instruction::LocalGet(val_bits));
    fb.op(Instruction::LocalGet(hash));
    fb.op(Instruction::LocalGet(flags));
    fb.op(Instruction::Call(FN_HAMT_PUT_NODE));
    fb.op(Instruction::LocalSet(delta));
    fb.op(Instruction::LocalSet(new_root));

    if !is_map_const {
      // Set no-op fast path when shared (`!unique && delta == 0 && new_root == old_root`):
      // undo our `$rc_dup(old_root)` and return `coll_ptr` with zero outer allocation!
      fb.op(Instruction::LocalGet(unique));
      fb.op(Instruction::I32Eqz);
      fb.op(Instruction::LocalGet(delta));
      fb.op(Instruction::I32Eqz);
      fb.op(Instruction::I32And);
      fb.op(Instruction::LocalGet(new_root));
      fb.op(Instruction::LocalGet(old_root));
      fb.op(Instruction::I32Eq);
      fb.op(Instruction::I32And);
      fb.op(Instruction::If(BlockType::Empty));
      fb.op(Instruction::LocalGet(new_root));
      fb.op(Instruction::Call(FN_RC_DROP));
      fb.op(Instruction::LocalGet(coll_ptr));
      fb.op(Instruction::Return);
      fb.op(Instruction::End);
    }
  }
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(unique));
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(coll_ptr));
    fb.op(Instruction::I32Const(16 << 16));
    fb.op(Instruction::LocalGet(eff_desc));
    fb.op(Instruction::I32Or);
    fb.op(Instruction::I32Store(mem_i32(4)));

    fb.op(Instruction::LocalGet(coll_ptr));
    fb.op(Instruction::LocalGet(old_len));
    fb.op(Instruction::LocalGet(delta));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::I32Store(mem_i32(8)));

    fb.op(Instruction::LocalGet(coll_ptr));
    fb.op(Instruction::LocalGet(new_root));
    fb.op(Instruction::I32Store(mem_i32(12)));

    fb.op(Instruction::LocalGet(coll_ptr));
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::LocalSet(bytes));
  emit_alloc_typed(&mut fb, bytes, eff_desc, out_coll);

  fb.op(Instruction::LocalGet(out_coll));
  fb.op(Instruction::LocalGet(old_len));
  fb.op(Instruction::LocalGet(delta));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::I32Store(mem_i32(8)));

  fb.op(Instruction::LocalGet(out_coll));
  fb.op(Instruction::LocalGet(new_root));
  fb.op(Instruction::I32Store(mem_i32(12)));

  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::Call(FN_RC_DROP));

  fb.op(Instruction::LocalGet(out_coll));
  fb.finish()
}

/// `$hamt_map_assoc(map_ptr: i32, outer_desc: i32, key_bits: i64, val_bits: i64, hash: i32, flags: i32, count_reuse: i32) -> i32`
pub(in crate::perceus_codegen) fn build_rt_hamt_map_assoc() -> Function {
  build_rt_hamt_outer_put(true)
}

/// `$hamt_set_include(set_ptr: i32, outer_desc: i32, elem_bits: i64, hash: i32, flags: i32, count_reuse: i32) -> i32`
pub(in crate::perceus_codegen) fn build_rt_hamt_set_include() -> Function {
  build_rt_hamt_outer_put(false)
}

/// `$hamt_del_node(node: i32, outer_desc: i32, shift: i32, key_bits: i64, hash: i32, key_mode: i32) -> (i32, i32)`:
/// Deletes a guaranteed-present key from `node` (consuming 1 owned RC ref to `node`, borrowing `key_bits`).
/// Performs Perceus `rc == 1` in-place compaction or `rc > 1` path-copy + canonical singleton compaction.
/// Returns `(res_ptr, is_inline_singleton)`:
/// - `is_inline_singleton == 0`: `res_ptr` is a normal sub-node (`>= 2` entries, or 1-entry root at `shift == 0`).
/// - `is_inline_singleton == 1`: `res_ptr` is a 1-entry bitmap node shell carrying the sole surviving entry at `+16`
///   to be pulled inline into its parent's `data_map`.
pub(in crate::perceus_codegen) fn build_rt_hamt_del_node() -> Function {
  // Params: 0=node, 1=outer_desc, 2=shift, 3=key_bits(i64), 4=hash, 5=key_mode
  let mut fb = RawFnBuilder::new(6);
  let node = 0u32;
  let outer_desc = 1u32;
  let shift = 2u32;
  let key_bits = 3u32;
  let hash = 4u32;
  let key_mode = 5u32;

  let is_map = fb.alloc_i32();
  let entry_bytes = fb.alloc_i32();
  let key_heap = fb.alloc_i32();
  let val_heap = fb.alloc_i32();
  let unique = fb.alloc_i32();
  let node_desc = fb.alloc_i32();
  let bdesc = fb.alloc_i32();
  let hash_off = fb.alloc_i32();
  let count = fb.alloc_i32();
  let idx = fb.alloc_i32();
  let surv_idx = fb.alloc_i32();
  let ep = fb.alloc_i32();
  let ep2 = fb.alloc_i32();
  let bytes = fb.alloc_i32();
  let dst = fb.alloc_i32();
  let i_tmp = fb.alloc_i32();
  let bit = fb.alloc_i32();
  let data_map = fb.alloc_i32();
  let node_map = fb.alloc_i32();
  let data_cnt = fb.alloc_i32();
  let node_cnt = fb.alloc_i32();
  let cidx = fb.alloc_i32();
  let cptr = fb.alloc_i32();
  let child_res = fb.alloc_i32();
  let child_sing = fb.alloc_i32();
  let old_cbase = fb.alloc_i32();
  let new_cbase = fb.alloc_i32();
  let sk = fb.alloc_i64();
  let sv = fb.alloc_i64();
  let sh = fb.alloc_i32();
  let sf = fb.alloc_i32();

  emit_decode_outer_desc(&mut fb, outer_desc, is_map, entry_bytes, key_heap, val_heap);

  fb.op(Instruction::LocalGet(outer_desc));
  fb.op(Instruction::I32Const(HAMT_BITMAP_DESC_OFFSET));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalSet(bdesc));

  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Const(8));
  fb.op(Instruction::LocalGet(is_map));
  fb.op(Instruction::Select);
  fb.op(Instruction::LocalSet(hash_off));

  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Load(mem_i32(0)));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Eq);
  fb.op(Instruction::LocalSet(unique));

  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Load(mem_i32(4)));
  fb.op(Instruction::I32Const(0xFFFF));
  fb.op(Instruction::I32And);
  fb.op(Instruction::LocalTee(node_desc));
  fb.op(Instruction::I32Const(DESC_HAMT_COLL_SET_SCALAR));
  fb.op(Instruction::I32GeU);
  fb.op(Instruction::If(BlockType::Empty));
  {
    // --- Collision Leaf Node (`count >= 2`) ---
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Load(mem_i32(12)));
    fb.op(Instruction::LocalSet(count));
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::LocalSet(idx));

    fb.op(Instruction::Block(BlockType::Empty));
    fb.op(Instruction::Loop(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(idx));
      fb.op(Instruction::LocalGet(count));
      fb.op(Instruction::I32GeU);
      fb.op(Instruction::BrIf(1));

      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::I32Const(16));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(idx));
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::I32Mul);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalTee(ep));
      fb.op(Instruction::I64Load(mem_i64(0)));

      fb.op(Instruction::LocalGet(ep));
      fb.op(Instruction::LocalGet(hash_off));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::I32Load(mem_i32(4)));
      fb.op(Instruction::I32Const(0xFF));
      fb.op(Instruction::I32And);

      fb.op(Instruction::LocalGet(key_bits));
      fb.op(Instruction::LocalGet(key_mode));
      fb.op(Instruction::Call(FN_HAMT_VAL_EQ));
      fb.op(Instruction::BrIf(1));

      fb.inc_i32(idx);
      fb.op(Instruction::Br(0));
    }
    fb.op(Instruction::End);
    fb.op(Instruction::End);

    // If `count == 2`, collapse the 2-entry collision leaf into a 1-entry singleton bitmap carrier!
    fb.op(Instruction::LocalGet(count));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Eq);
    fb.op(Instruction::If(BlockType::Empty));
    {
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::LocalGet(idx));
      fb.op(Instruction::I32Sub);
      fb.op(Instruction::LocalSet(surv_idx));

      fb.op(Instruction::I32Const(16));
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalSet(bytes));
      emit_alloc_typed(&mut fb, bytes, bdesc, dst);

      fb.op(Instruction::LocalGet(dst));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Store(mem_i32(8)));
      fb.op(Instruction::LocalGet(dst));
      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::I32Store(mem_i32(12)));

      fb.op(Instruction::LocalGet(dst));
      fb.op(Instruction::I32Const(16));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalTee(ep2));
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::I32Const(16));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(surv_idx));
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::I32Mul);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

      fb.op(Instruction::LocalGet(unique));
      fb.op(Instruction::If(BlockType::Empty));
      {
        emit_entry_rc_op(&mut fb, ep, key_heap, val_heap, FN_RC_DROP);
        fb.op(Instruction::LocalGet(node));
        fb.op(Instruction::Call(FN_FREE));
      }
      fb.op(Instruction::Else);
      {
        emit_entry_rc_op(&mut fb, ep2, key_heap, val_heap, FN_RC_DUP);
        fb.op(Instruction::LocalGet(node));
        fb.op(Instruction::Call(FN_RC_DROP));
      }
      fb.op(Instruction::End);

      fb.op(Instruction::LocalGet(dst));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::Return);
    }
    fb.op(Instruction::End);

    // `count > 2`: shrink collision leaf to `count - 1` entries.
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::LocalGet(count));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(bytes));
    emit_alloc_typed(&mut fb, bytes, node_desc, dst);

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::LocalGet(hash));
    fb.op(Instruction::I32Store(mem_i32(8)));

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::LocalGet(count));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::I32Store(mem_i32(12)));

    // Copy 0..idx
    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalTee(new_cbase));
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(idx));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    // Copy (idx + 1)..count
    fb.op(Instruction::LocalGet(new_cbase));
    fb.op(Instruction::LocalGet(idx));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);

    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Add);

    fb.op(Instruction::LocalGet(count));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::LocalGet(idx));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    fb.op(Instruction::LocalGet(unique));
    fb.op(Instruction::If(BlockType::Empty));
    {
      emit_entry_rc_op(&mut fb, ep, key_heap, val_heap, FN_RC_DROP);
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::Call(FN_FREE));
    }
    fb.op(Instruction::Else);
    {
      fb.op(Instruction::LocalGet(count));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Sub);
      fb.op(Instruction::LocalSet(surv_idx));
      emit_dup_entries_range(&mut fb, new_cbase, surv_idx, entry_bytes, key_heap, val_heap, None, i_tmp, ep2);
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::Call(FN_RC_DROP));
    }
    fb.op(Instruction::End);

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  // --- Bitmap HAMT Node ---
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::LocalGet(hash));
  fb.op(Instruction::LocalGet(shift));
  fb.op(Instruction::I32ShrU);
  fb.op(Instruction::I32Const(31));
  fb.op(Instruction::I32And);
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::LocalSet(bit));

  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Load(mem_i32(8)));
  fb.op(Instruction::LocalTee(data_map));
  fb.op(Instruction::I32Popcnt);
  fb.op(Instruction::LocalSet(data_cnt));

  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Load(mem_i32(12)));
  fb.op(Instruction::LocalTee(node_map));
  fb.op(Instruction::I32Popcnt);
  fb.op(Instruction::LocalSet(node_cnt));

  // Branch A: `(data_map & bit) != 0` -> delete inline entry at `idx`
  fb.op(Instruction::LocalGet(data_map));
  fb.op(Instruction::LocalGet(bit));
  fb.op(Instruction::I32And);
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(data_map));
    fb.op(Instruction::LocalGet(bit));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::I32And);
    fb.op(Instruction::I32Popcnt);
    fb.op(Instruction::LocalTee(idx));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(ep));

    // Allocate shrunk bitmap node (`data_cnt - 1` entries, `node_cnt` children).
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(node_cnt));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(bytes));
    emit_alloc_typed(&mut fb, bytes, bdesc, dst);

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::LocalGet(data_map));
    fb.op(Instruction::LocalGet(bit));
    fb.op(Instruction::I32Xor);
    fb.op(Instruction::I32Store(mem_i32(8)));

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::LocalGet(node_map));
    fb.op(Instruction::I32Store(mem_i32(12)));

    // Copy 0..idx
    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalTee(new_cbase));
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(idx));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    // Copy (idx + 1)..data_cnt + all node_cnt child pointers in one contiguous slice!
    fb.op(Instruction::LocalGet(new_cbase));
    fb.op(Instruction::LocalGet(idx));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);

    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Add);

    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::LocalGet(idx));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::LocalGet(node_cnt));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    fb.op(Instruction::LocalGet(unique));
    fb.op(Instruction::If(BlockType::Empty));
    {
      emit_entry_rc_op(&mut fb, ep, key_heap, val_heap, FN_RC_DROP);
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::Call(FN_FREE));
      fb.op(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::GlobalSet(GLOBAL_REUSE_HITS));
    }
    fb.op(Instruction::Else);
    {
      fb.op(Instruction::LocalGet(data_cnt));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Sub);
      fb.op(Instruction::LocalSet(count));
      emit_dup_entries_range(&mut fb, new_cbase, count, entry_bytes, key_heap, val_heap, None, i_tmp, ep2);
      fb.op(Instruction::LocalGet(new_cbase));
      fb.op(Instruction::LocalGet(count));
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::I32Mul);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalSet(old_cbase));
      emit_dup_children_range(&mut fb, old_cbase, node_cnt, None, i_tmp);
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::Call(FN_RC_DROP));
    }
    fb.op(Instruction::End);

    // Canonical compaction: if `shift > 0 && (data_cnt - 1) == 1 && node_cnt == 0`, signal `is_inline_singleton = 1`!
    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::LocalGet(shift));
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::I32GtU);
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Eq);
    fb.op(Instruction::I32And);
    fb.op(Instruction::LocalGet(node_cnt));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::I32And);
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  // Branch B: `(node_map & bit) != 0` -> recurse into child sub-node at `cidx`
  fb.op(Instruction::LocalGet(node_map));
  fb.op(Instruction::LocalGet(bit));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Sub);
  fb.op(Instruction::I32And);
  fb.op(Instruction::I32Popcnt);
  fb.op(Instruction::LocalSet(cidx));

  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(data_cnt));
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalTee(old_cbase));
  fb.op(Instruction::LocalGet(cidx));
  fb.op(Instruction::I32Const(2));
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::I32Add);
  fb.op(Instruction::I32Load(mem_i32(0)));
  fb.op(Instruction::LocalSet(cptr));

  fb.op(Instruction::LocalGet(unique));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::LocalGet(cptr));
  fb.op(Instruction::Call(FN_RC_DUP));
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(cptr));
  fb.op(Instruction::LocalGet(outer_desc));
  fb.op(Instruction::LocalGet(shift));
  fb.op(Instruction::I32Const(5));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(key_bits));
  fb.op(Instruction::LocalGet(hash));
  fb.op(Instruction::LocalGet(key_mode));
  fb.op(Instruction::Call(FN_HAMT_DEL_NODE));
  fb.op(Instruction::LocalSet(child_sing));
  fb.op(Instruction::LocalSet(child_res));

  // Sub-branch B1: child did NOT collapse to an inline singleton (`child_sing == 0`)
  fb.op(Instruction::LocalGet(child_sing));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(unique));
    fb.op(Instruction::If(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(old_cbase));
      fb.op(Instruction::LocalGet(cidx));
      fb.op(Instruction::I32Const(2));
      fb.op(Instruction::I32Shl);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(child_res));
      fb.op(Instruction::I32Store(mem_i32(0)));

      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::Return);
    }
    fb.op(Instruction::End);

    // Path-copy `node`, replace `cidx` with `child_res`, dup inline entries & other children, drop `node`.
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(node_cnt));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(bytes));
    emit_alloc_typed(&mut fb, bytes, bdesc, dst);

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(8));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Const(8));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(bytes));
    fb.op(Instruction::I32Const(8));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(old_cbase));
    emit_dup_entries_range(&mut fb, old_cbase, data_cnt, entry_bytes, key_heap, val_heap, None, i_tmp, ep2);

    fb.op(Instruction::LocalGet(old_cbase));
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::LocalGet(entry_bytes));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalTee(new_cbase));
    fb.op(Instruction::LocalGet(cidx));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(child_res));
    fb.op(Instruction::I32Store(mem_i32(0)));

    emit_dup_children_range(&mut fb, new_cbase, node_cnt, Some(cidx), i_tmp);
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::Call(FN_RC_DROP));
    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  // Sub-branch B2: `child_sing == 1` (`child_res` is a unique 1-entry bitmap carrier holding the sole surviving entry).
  // If `node` itself had `data_cnt == 0 && node_cnt == 1`, cascade the singleton directly upward!
  fb.op(Instruction::LocalGet(data_cnt));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::LocalGet(node_cnt));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Eq);
  fb.op(Instruction::I32And);
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(unique));
    fb.op(Instruction::If(BlockType::Empty));
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::Call(FN_FREE));
    fb.op(Instruction::Else);
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::Call(FN_RC_DROP));
    fb.op(Instruction::End);

    fb.op(Instruction::LocalGet(shift));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::If(BlockType::Empty));
    {
      // At root (`shift == 0`): finalize `child_res.data_map = 1 << (sh & 31)` and return `(child_res, 0)`!
      fb.op(Instruction::LocalGet(child_res));
      fb.op(Instruction::I32Const(16));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(hash_off));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::I32Load(mem_i32(0)));
      fb.op(Instruction::LocalSet(sh));

      fb.op(Instruction::LocalGet(child_res));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::LocalGet(sh));
      fb.op(Instruction::I32Const(31));
      fb.op(Instruction::I32And);
      fb.op(Instruction::I32Shl);
      fb.op(Instruction::I32Store(mem_i32(8)));

      fb.op(Instruction::LocalGet(child_res));
      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::I32Store(mem_i32(12)));

      fb.op(Instruction::LocalGet(child_res));
      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::Return);
    }
    fb.op(Instruction::End);

    // Non-root unary spine node: bubble `(child_res, 1)` directly to parent!
    fb.op(Instruction::LocalGet(child_res));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  // Pull surviving entry `(sk, sv, sh, sf)` out of `child_res + 16`, `$free(child_res)`,
  // insert inline into `data_map | bit` at `idx`, and remove `cidx` from `node_map ^ bit`.
  fb.op(Instruction::LocalGet(child_res));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalSet(ep));
  emit_read_entry(&mut fb, ep, is_map, sk, sv, sh, sf);
  fb.op(Instruction::LocalGet(child_res));
  fb.op(Instruction::Call(FN_FREE));

  fb.op(Instruction::LocalGet(data_map));
  fb.op(Instruction::LocalGet(bit));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Sub);
  fb.op(Instruction::I32And);
  fb.op(Instruction::I32Popcnt);
  fb.op(Instruction::LocalSet(idx));

  // bytes = 16 + (data_cnt + 1) * entry_bytes + (node_cnt - 1) * 4
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::LocalGet(data_cnt));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(node_cnt));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Sub);
  fb.op(Instruction::I32Const(2));
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalSet(bytes));
  emit_alloc_typed(&mut fb, bytes, bdesc, dst);

  fb.op(Instruction::LocalGet(dst));
  fb.op(Instruction::LocalGet(data_map));
  fb.op(Instruction::LocalGet(bit));
  fb.op(Instruction::I32Or);
  fb.op(Instruction::I32Store(mem_i32(8)));

  fb.op(Instruction::LocalGet(dst));
  fb.op(Instruction::LocalGet(node_map));
  fb.op(Instruction::LocalGet(bit));
  fb.op(Instruction::I32Xor);
  fb.op(Instruction::I32Store(mem_i32(12)));

  // Copy data entries 0..idx
  fb.op(Instruction::LocalGet(dst));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(idx));
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

  // Write pulled-up entry `(sk, sv, sh, sf)` at `idx`
  fb.op(Instruction::LocalGet(dst));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(idx));
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalSet(ep2));
  emit_write_entry(&mut fb, ep2, is_map, sk, sv, sh, sf);

  // Copy data entries idx..data_cnt
  fb.op(Instruction::LocalGet(ep2));
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Add);

  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(idx));
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::I32Add);

  fb.op(Instruction::LocalGet(data_cnt));
  fb.op(Instruction::LocalGet(idx));
  fb.op(Instruction::I32Sub);
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

  // Copy children 0..cidx
  fb.op(Instruction::LocalGet(dst));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(data_cnt));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalGet(entry_bytes));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::I32Add);
  fb.op(Instruction::LocalTee(new_cbase));

  fb.op(Instruction::LocalGet(old_cbase));
  fb.op(Instruction::LocalGet(cidx));
  fb.op(Instruction::I32Const(2));
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

  // Copy children (cidx + 1)..node_cnt
  fb.op(Instruction::LocalGet(new_cbase));
  fb.op(Instruction::LocalGet(cidx));
  fb.op(Instruction::I32Const(2));
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::I32Add);

  fb.op(Instruction::LocalGet(old_cbase));
  fb.op(Instruction::LocalGet(cidx));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Add);
  fb.op(Instruction::I32Const(2));
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::I32Add);

  fb.op(Instruction::LocalGet(node_cnt));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Sub);
  fb.op(Instruction::LocalGet(cidx));
  fb.op(Instruction::I32Sub);
  fb.op(Instruction::I32Const(2));
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 });

  fb.op(Instruction::LocalGet(unique));
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::Call(FN_FREE));
  }
  fb.op(Instruction::Else);
  {
    fb.op(Instruction::LocalGet(dst));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(old_cbase));
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(count));
    emit_dup_entries_range(&mut fb, old_cbase, count, entry_bytes, key_heap, val_heap, Some(idx), i_tmp, ep2);

    fb.op(Instruction::LocalGet(node_cnt));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::LocalSet(count));
    emit_dup_children_range(&mut fb, new_cbase, count, None, i_tmp);

    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::Call(FN_RC_DROP));
  }
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(dst));
  fb.op(Instruction::I32Const(0));
  fb.finish()
}

/// Shared outer-root `dissoc` / `exclude` builder (consumes `coll_ptr`, borrows `key_bits`).
fn build_rt_hamt_outer_del(is_map_const: bool) -> Function {
  // Params: 0=coll_ptr, 1=key_bits(i64), 2=hash, 3=key_mode
  let mut fb = RawFnBuilder::new(4);
  let coll_ptr = 0u32;
  let key_bits = 1u32;
  let hash = 2u32;
  let key_mode = 3u32;

  let old_root = fb.alloc_i32();
  let old_len = fb.alloc_i32();
  let outer_desc = fb.alloc_i32();
  let unique = fb.alloc_i32();
  let new_root = fb.alloc_i32();
  let unused_sing = fb.alloc_i32();
  let bytes = fb.alloc_i32();
  let out_coll = fb.alloc_i32();

  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::I32Load(mem_i32(12)));
  fb.op(Instruction::LocalTee(old_root));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  // Fast O(log32 N) check: if key is absent, return `coll_ptr` untouched with zero allocations!
  fb.op(Instruction::LocalGet(old_root));
  fb.op(Instruction::I32Const(i32::from(is_map_const)));
  fb.op(Instruction::LocalGet(key_bits));
  fb.op(Instruction::LocalGet(hash));
  fb.op(Instruction::LocalGet(key_mode));
  fb.op(Instruction::Call(FN_HAMT_FIND_ENTRY));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::I32Load(mem_i32(4)));
  fb.op(Instruction::I32Const(0xFFFF));
  fb.op(Instruction::I32And);
  fb.op(Instruction::LocalSet(outer_desc));

  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::I32Load(mem_i32(0)));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Eq);
  fb.op(Instruction::LocalSet(unique));

  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::I32Load(mem_i32(8)));
  fb.op(Instruction::LocalTee(old_len));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Eq);
  fb.op(Instruction::If(BlockType::Empty));
  {
    // Deleting the sole element -> canonical empty root (`len = 0, root_ptr = 0`)!
    fb.op(Instruction::LocalGet(unique));
    fb.op(Instruction::If(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(old_root));
      fb.op(Instruction::Call(FN_RC_DROP));
      fb.op(Instruction::LocalGet(coll_ptr));
      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::I32Store(mem_i32(8)));
      fb.op(Instruction::LocalGet(coll_ptr));
      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::I32Store(mem_i32(12)));
      fb.op(Instruction::GlobalGet(GLOBAL_REUSE_HITS));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::GlobalSet(GLOBAL_REUSE_HITS));
      fb.op(Instruction::LocalGet(coll_ptr));
      fb.op(Instruction::Return);
    }
    fb.op(Instruction::End);

    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::LocalSet(bytes));
    emit_alloc_typed(&mut fb, bytes, outer_desc, out_coll);
    fb.op(Instruction::LocalGet(out_coll));
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::I32Store(mem_i32(8)));
    fb.op(Instruction::LocalGet(out_coll));
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::I32Store(mem_i32(12)));
    fb.op(Instruction::LocalGet(coll_ptr));
    fb.op(Instruction::Call(FN_RC_DROP));
    fb.op(Instruction::LocalGet(out_coll));
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(unique));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::LocalGet(old_root));
  fb.op(Instruction::Call(FN_RC_DUP));
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(old_root));
  fb.op(Instruction::LocalGet(outer_desc));
  fb.op(Instruction::I32Const(0)); // shift = 0
  fb.op(Instruction::LocalGet(key_bits));
  fb.op(Instruction::LocalGet(hash));
  fb.op(Instruction::LocalGet(key_mode));
  fb.op(Instruction::Call(FN_HAMT_DEL_NODE));
  fb.op(Instruction::LocalSet(unused_sing));
  fb.op(Instruction::LocalSet(new_root));

  fb.op(Instruction::LocalGet(unique));
  fb.op(Instruction::If(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(coll_ptr));
    fb.op(Instruction::LocalGet(old_len));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::I32Store(mem_i32(8)));

    fb.op(Instruction::LocalGet(coll_ptr));
    fb.op(Instruction::LocalGet(new_root));
    fb.op(Instruction::I32Store(mem_i32(12)));

    fb.op(Instruction::LocalGet(coll_ptr));
    fb.op(Instruction::Return);
  }
  fb.op(Instruction::End);

  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::LocalSet(bytes));
  emit_alloc_typed(&mut fb, bytes, outer_desc, out_coll);

  fb.op(Instruction::LocalGet(out_coll));
  fb.op(Instruction::LocalGet(old_len));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Sub);
  fb.op(Instruction::I32Store(mem_i32(8)));

  fb.op(Instruction::LocalGet(out_coll));
  fb.op(Instruction::LocalGet(new_root));
  fb.op(Instruction::I32Store(mem_i32(12)));

  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::Call(FN_RC_DROP));
  fb.op(Instruction::LocalGet(out_coll));
  fb.finish()
}

/// `$hamt_map_dissoc(map_ptr: i32, key_bits: i64, hash: i32, key_mode: i32) -> i32`
pub(in crate::perceus_codegen) fn build_rt_hamt_map_dissoc() -> Function {
  build_rt_hamt_outer_del(true)
}

/// `$hamt_set_exclude(set_ptr: i32, elem_bits: i64, hash: i32, key_mode: i32) -> i32`
pub(in crate::perceus_codegen) fn build_rt_hamt_set_exclude() -> Function {
  build_rt_hamt_outer_del(false)
}

/// `$hamt_iter_init(coll_ptr: i32) -> i32`:
/// Returns `0` without allocation when `coll_ptr` is empty; otherwise allocates an 80-byte
/// stack cursor from the O(1) small-block free list (must be released with `$free(cursor)`).
pub(in crate::perceus_codegen) fn build_rt_hamt_iter_init() -> Function {
  // Param: 0=coll_ptr
  let mut fb = RawFnBuilder::new(1);
  let coll_ptr = 0u32;
  let root = fb.alloc_i32();
  let cursor = fb.alloc_i32();

  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::I32Load(mem_i32(12)));
  fb.op(Instruction::LocalTee(root));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  fb.op(Instruction::I32Const(HAMT_CURSOR_BYTES));
  fb.op(Instruction::Call(FN_ALLOC));
  fb.op(Instruction::LocalTee(cursor));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::I32Store(mem_i32(8))); // sp = 1

  fb.op(Instruction::LocalGet(cursor));
  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::I32Load(mem_i32(4)));
  fb.op(Instruction::I32Const(0xFFFF));
  fb.op(Instruction::I32And);
  fb.op(Instruction::I32Const(DESC_MAP_SS));
  fb.op(Instruction::I32GeU);
  fb.op(Instruction::I32Store(mem_i32(12))); // is_map

  fb.op(Instruction::LocalGet(cursor));
  fb.op(Instruction::LocalGet(root));
  fb.op(Instruction::I32Store(mem_i32(16))); // frame[0].node = root

  fb.op(Instruction::LocalGet(cursor));
  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::I32Store(mem_i32(20))); // frame[0].pos = 0

  fb.op(Instruction::LocalGet(cursor));
  fb.finish()
}

/// `$hamt_iter_next(cursor: i32) -> i32`:
/// Advances `cursor` and returns the next inline entry pointer (`!= 0`), or `0` when exhausted.
pub(in crate::perceus_codegen) fn build_rt_hamt_iter_next() -> Function {
  // Param: 0=cursor
  let mut fb = RawFnBuilder::new(1);
  let cursor = 0u32;
  let entry_bytes = fb.alloc_i32();
  let sp = fb.alloc_i32();
  let top = fb.alloc_i32();
  let node = fb.alloc_i32();
  let pos = fb.alloc_i32();
  let data_cnt = fb.alloc_i32();
  let node_cnt = fb.alloc_i32();
  let cidx = fb.alloc_i32();
  let child = fb.alloc_i32();

  fb.op(Instruction::LocalGet(cursor));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  fb.op(Instruction::I32Const(24));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::LocalGet(cursor));
  fb.op(Instruction::I32Load(mem_i32(12)));
  fb.op(Instruction::Select);
  fb.op(Instruction::LocalSet(entry_bytes));

  fb.op(Instruction::Block(BlockType::Empty));
  fb.op(Instruction::Loop(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(cursor));
    fb.op(Instruction::I32Load(mem_i32(8)));
    fb.op(Instruction::LocalTee(sp));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::BrIf(1));

    fb.op(Instruction::LocalGet(cursor));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(sp));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::I32Const(3));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalTee(top));
    fb.op(Instruction::I32Load(mem_i32(0)));
    fb.op(Instruction::LocalSet(node));

    fb.op(Instruction::LocalGet(top));
    fb.op(Instruction::I32Load(mem_i32(4)));
    fb.op(Instruction::LocalSet(pos));

    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Load(mem_i32(4)));
    fb.op(Instruction::I32Const(0xFFFF));
    fb.op(Instruction::I32And);
    fb.op(Instruction::I32Const(DESC_HAMT_COLL_SET_SCALAR));
    fb.op(Instruction::I32GeU);
    fb.op(Instruction::If(BlockType::Empty));
    {
      // Collision leaf
      fb.op(Instruction::LocalGet(pos));
      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::I32Load(mem_i32(12)));
      fb.op(Instruction::I32LtU);
      fb.op(Instruction::If(BlockType::Empty));
      {
        fb.op(Instruction::LocalGet(top));
        fb.op(Instruction::LocalGet(pos));
        fb.op(Instruction::I32Const(1));
        fb.op(Instruction::I32Add);
        fb.op(Instruction::I32Store(mem_i32(4)));

        fb.op(Instruction::LocalGet(node));
        fb.op(Instruction::I32Const(16));
        fb.op(Instruction::I32Add);
        fb.op(Instruction::LocalGet(pos));
        fb.op(Instruction::LocalGet(entry_bytes));
        fb.op(Instruction::I32Mul);
        fb.op(Instruction::I32Add);
        fb.op(Instruction::Return);
      }
      fb.op(Instruction::End);

      fb.op(Instruction::LocalGet(cursor));
      fb.op(Instruction::LocalGet(sp));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Sub);
      fb.op(Instruction::I32Store(mem_i32(8)));
      fb.op(Instruction::Br(1));
    }
    fb.op(Instruction::End);

    // Bitmap node
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Load(mem_i32(8)));
    fb.op(Instruction::I32Popcnt);
    fb.op(Instruction::LocalSet(data_cnt));

    fb.op(Instruction::LocalGet(pos));
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::I32LtU);
    fb.op(Instruction::If(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(top));
      fb.op(Instruction::LocalGet(pos));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::I32Store(mem_i32(4)));

      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::I32Const(16));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(pos));
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::I32Mul);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::Return);
    }
    fb.op(Instruction::End);

    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Load(mem_i32(12)));
    fb.op(Instruction::I32Popcnt);
    fb.op(Instruction::LocalSet(node_cnt));

    fb.op(Instruction::LocalGet(pos));
    fb.op(Instruction::LocalGet(data_cnt));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::LocalTee(cidx));
    fb.op(Instruction::LocalGet(node_cnt));
    fb.op(Instruction::I32LtU);
    fb.op(Instruction::If(BlockType::Empty));
    {
      fb.op(Instruction::LocalGet(top));
      fb.op(Instruction::LocalGet(pos));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::I32Store(mem_i32(4)));

      fb.op(Instruction::LocalGet(node));
      fb.op(Instruction::I32Const(16));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(data_cnt));
      fb.op(Instruction::LocalGet(entry_bytes));
      fb.op(Instruction::I32Mul);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::LocalGet(cidx));
      fb.op(Instruction::I32Const(2));
      fb.op(Instruction::I32Shl);
      fb.op(Instruction::I32Add);
      fb.op(Instruction::I32Load(mem_i32(0)));
      fb.op(Instruction::LocalSet(child));

      fb.op(Instruction::LocalGet(top));
      fb.op(Instruction::LocalGet(child));
      fb.op(Instruction::I32Store(mem_i32(8)));
      fb.op(Instruction::LocalGet(top));
      fb.op(Instruction::I32Const(0));
      fb.op(Instruction::I32Store(mem_i32(12)));

      fb.op(Instruction::LocalGet(cursor));
      fb.op(Instruction::LocalGet(sp));
      fb.op(Instruction::I32Const(1));
      fb.op(Instruction::I32Add);
      fb.op(Instruction::I32Store(mem_i32(8)));
      fb.op(Instruction::Br(1));
    }
    fb.op(Instruction::End);

    fb.op(Instruction::LocalGet(cursor));
    fb.op(Instruction::LocalGet(sp));
    fb.op(Instruction::I32Const(1));
    fb.op(Instruction::I32Sub);
    fb.op(Instruction::I32Store(mem_i32(8)));
    fb.op(Instruction::Br(0));
  }
  fb.op(Instruction::End);
  fb.op(Instruction::End);

  fb.op(Instruction::I32Const(0));
  fb.finish()
}

/// `$hamt_collect_entries(coll_ptr: i32) -> i32`:
/// Allocates an array buffer (header `+0..+8`, `entry_ptrs[0..len]` at `+8 + i*4`) containing all
/// `len` inline entry pointers of `coll_ptr` (must be freed with `$free(buf)`), or `0` when `len == 0`.
pub(in crate::perceus_codegen) fn build_rt_hamt_collect_entries() -> Function {
  // Param: 0=coll_ptr
  let mut fb = RawFnBuilder::new(1);
  let coll_ptr = 0u32;
  let len = fb.alloc_i32();
  let buf = fb.alloc_i32();
  let cursor = fb.alloc_i32();
  let idx = fb.alloc_i32();
  let ep = fb.alloc_i32();

  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::I32Load(mem_i32(8)));
  fb.op(Instruction::LocalTee(len));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  // Reserve 8-byte allocator header `[rc, size_tag<<16]` so `$free(buf)` works identically for small & large blocks!
  fb.op(Instruction::I32Const(8));
  fb.op(Instruction::LocalGet(len));
  fb.op(Instruction::I32Const(2));
  fb.op(Instruction::I32Shl);
  fb.op(Instruction::I32Add);
  fb.op(Instruction::Call(FN_ALLOC));
  fb.op(Instruction::LocalSet(buf));

  fb.op(Instruction::LocalGet(coll_ptr));
  fb.op(Instruction::Call(FN_HAMT_ITER_INIT));
  fb.op(Instruction::LocalSet(cursor));

  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::LocalSet(idx));

  fb.op(Instruction::Block(BlockType::Empty));
  fb.op(Instruction::Loop(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(cursor));
    fb.op(Instruction::Call(FN_HAMT_ITER_NEXT));
    fb.op(Instruction::LocalTee(ep));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::BrIf(1));

    fb.op(Instruction::LocalGet(buf));
    fb.op(Instruction::LocalGet(idx));
    fb.op(Instruction::I32Const(2));
    fb.op(Instruction::I32Shl);
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::I32Store(mem_i32(8)));

    fb.inc_i32(idx);
    fb.op(Instruction::Br(0));
  }
  fb.op(Instruction::End);
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(cursor));
  fb.op(Instruction::Call(FN_FREE));

  fb.op(Instruction::LocalGet(buf));
  fb.finish()
}

/// `$hamt_first_entry(coll_ptr: i32) -> i32`:
/// Zero-allocation O(log32 N) lookup of the first entry in `coll_ptr` (for `&map:destruct` / `&set:destruct`),
/// or `0` if empty.
pub(in crate::perceus_codegen) fn build_rt_hamt_first_entry() -> Function {
  // Param: 0=coll_ptr
  let mut fb = RawFnBuilder::new(1);
  let node = fb.alloc_i32();

  fb.op(Instruction::LocalGet(0));
  fb.op(Instruction::I32Load(mem_i32(12)));
  fb.op(Instruction::LocalTee(node));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  fb.op(Instruction::Block(BlockType::Empty));
  fb.op(Instruction::Loop(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Load(mem_i32(4)));
    fb.op(Instruction::I32Const(0xFFFF));
    fb.op(Instruction::I32And);
    fb.op(Instruction::I32Const(DESC_HAMT_COLL_SET_SCALAR));
    fb.op(Instruction::I32GeU);
    fb.op(Instruction::BrIf(1));

    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Load(mem_i32(8)));
    fb.op(Instruction::BrIf(1)); // data_map != 0 -> first entry is at node + 16!

    // data_map == 0 -> descend into first child at node + 16
    fb.op(Instruction::LocalGet(node));
    fb.op(Instruction::I32Load(mem_i32(16)));
    fb.op(Instruction::LocalSet(node));
    fb.op(Instruction::Br(0));
  }
  fb.op(Instruction::End);
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(node));
  fb.op(Instruction::I32Const(16));
  fb.op(Instruction::I32Add);
  fb.finish()
}

/// `$hamt_set_eq(a_ptr: i32, b_ptr: i32) -> i32`:
/// Order-independent borrowed structural equality for `Set` in `O(N log32 N)`.
pub(in crate::perceus_codegen) fn build_rt_hamt_set_eq() -> Function {
  // Params: 0=a_ptr, 1=b_ptr
  let mut fb = RawFnBuilder::new(2);
  let a_ptr = 0u32;
  let b_ptr = 1u32;
  let len = fb.alloc_i32();
  let cursor = fb.alloc_i32();
  let ep = fb.alloc_i32();

  fb.op(Instruction::LocalGet(a_ptr));
  fb.op(Instruction::LocalGet(b_ptr));
  fb.op(Instruction::I32Eq);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(a_ptr));
  fb.op(Instruction::I32Load(mem_i32(8)));
  fb.op(Instruction::LocalTee(len));
  fb.op(Instruction::LocalGet(b_ptr));
  fb.op(Instruction::I32Load(mem_i32(8)));
  fb.op(Instruction::I32Ne);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(len));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(a_ptr));
  fb.op(Instruction::Call(FN_HAMT_ITER_INIT));
  fb.op(Instruction::LocalSet(cursor));

  fb.op(Instruction::Block(BlockType::Empty));
  fb.op(Instruction::Loop(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(cursor));
    fb.op(Instruction::Call(FN_HAMT_ITER_NEXT));
    fb.op(Instruction::LocalTee(ep));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::BrIf(1));

    fb.op(Instruction::LocalGet(b_ptr));
    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::I64Load(mem_i64(0)));
    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::I32Load(mem_i32(8)));
    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::I32Load(mem_i32(12)));
    fb.op(Instruction::I32Const(0xFF));
    fb.op(Instruction::I32And);
    fb.op(Instruction::Call(FN_HAMT_SET_CONTAINS));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::If(BlockType::Empty));
    fb.op(Instruction::LocalGet(cursor));
    fb.op(Instruction::Call(FN_FREE));
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::Return);
    fb.op(Instruction::End);

    fb.op(Instruction::Br(0));
  }
  fb.op(Instruction::End);
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(cursor));
  fb.op(Instruction::Call(FN_FREE));
  fb.op(Instruction::I32Const(1));
  fb.finish()
}

/// `$hamt_map_eq(a_ptr: i32, b_ptr: i32) -> i32`:
/// Order-independent borrowed structural equality for `Map` in `O(N log32 N)`.
pub(in crate::perceus_codegen) fn build_rt_hamt_map_eq() -> Function {
  // Params: 0=a_ptr, 1=b_ptr
  let mut fb = RawFnBuilder::new(2);
  let a_ptr = 0u32;
  let b_ptr = 1u32;
  let len = fb.alloc_i32();
  let cursor = fb.alloc_i32();
  let ea = fb.alloc_i32();
  let eb = fb.alloc_i32();
  let flags_a = fb.alloc_i32();

  fb.op(Instruction::LocalGet(a_ptr));
  fb.op(Instruction::LocalGet(b_ptr));
  fb.op(Instruction::I32Eq);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(a_ptr));
  fb.op(Instruction::I32Load(mem_i32(8)));
  fb.op(Instruction::LocalTee(len));
  fb.op(Instruction::LocalGet(b_ptr));
  fb.op(Instruction::I32Load(mem_i32(8)));
  fb.op(Instruction::I32Ne);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::I32Const(0));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(len));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::I32Const(1));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(a_ptr));
  fb.op(Instruction::Call(FN_HAMT_ITER_INIT));
  fb.op(Instruction::LocalSet(cursor));

  fb.op(Instruction::Block(BlockType::Empty));
  fb.op(Instruction::Loop(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(cursor));
    fb.op(Instruction::Call(FN_HAMT_ITER_NEXT));
    fb.op(Instruction::LocalTee(ea));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::BrIf(1));

    fb.op(Instruction::LocalGet(ea));
    fb.op(Instruction::I32Load(mem_i32(20)));
    fb.op(Instruction::LocalSet(flags_a));

    fb.op(Instruction::LocalGet(b_ptr));
    fb.op(Instruction::LocalGet(ea));
    fb.op(Instruction::I64Load(mem_i64(0)));
    fb.op(Instruction::LocalGet(ea));
    fb.op(Instruction::I32Load(mem_i32(16)));
    fb.op(Instruction::LocalGet(flags_a));
    fb.op(Instruction::I32Const(0xFF));
    fb.op(Instruction::I32And);
    fb.op(Instruction::Call(FN_HAMT_MAP_GET));
    fb.op(Instruction::LocalTee(eb));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::If(BlockType::Empty));
    fb.op(Instruction::LocalGet(cursor));
    fb.op(Instruction::Call(FN_FREE));
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::Return);
    fb.op(Instruction::End);

    fb.op(Instruction::LocalGet(ea));
    fb.op(Instruction::I64Load(mem_i64(8)));
    fb.op(Instruction::LocalGet(flags_a));
    fb.op(Instruction::I32Const(8));
    fb.op(Instruction::I32ShrU);
    fb.op(Instruction::I32Const(0xFF));
    fb.op(Instruction::I32And);

    fb.op(Instruction::LocalGet(eb));
    fb.op(Instruction::I64Load(mem_i64(8)));
    fb.op(Instruction::LocalGet(eb));
    fb.op(Instruction::I32Load(mem_i32(20)));
    fb.op(Instruction::I32Const(8));
    fb.op(Instruction::I32ShrU);
    fb.op(Instruction::I32Const(0xFF));
    fb.op(Instruction::I32And);

    fb.op(Instruction::Call(FN_HAMT_VAL_EQ));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::If(BlockType::Empty));
    fb.op(Instruction::LocalGet(cursor));
    fb.op(Instruction::Call(FN_FREE));
    fb.op(Instruction::I32Const(0));
    fb.op(Instruction::Return);
    fb.op(Instruction::End);

    fb.op(Instruction::Br(0));
  }
  fb.op(Instruction::End);
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(cursor));
  fb.op(Instruction::Call(FN_FREE));
  fb.op(Instruction::I32Const(1));
  fb.finish()
}

/// `$hamt_set_hash(set_ptr: i32) -> i32`:
/// Order-independent commutative structural hash over all elements in `set_ptr`.
pub(in crate::perceus_codegen) fn build_rt_hamt_set_hash() -> Function {
  // Param: 0=set_ptr
  let mut fb = RawFnBuilder::new(1);
  let set_ptr = 0u32;
  let acc = fb.alloc_i32();
  let cursor = fb.alloc_i32();
  let ep = fb.alloc_i32();
  let eh = fb.alloc_i32();

  fb.op(Instruction::LocalGet(set_ptr));
  fb.op(Instruction::I32Load(mem_i32(8)));
  fb.op(Instruction::I32Const(0x9E37_79B9u32 as i32));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::LocalSet(acc));

  fb.op(Instruction::LocalGet(set_ptr));
  fb.op(Instruction::Call(FN_HAMT_ITER_INIT));
  fb.op(Instruction::LocalTee(cursor));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::LocalGet(acc));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  fb.op(Instruction::Block(BlockType::Empty));
  fb.op(Instruction::Loop(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(cursor));
    fb.op(Instruction::Call(FN_HAMT_ITER_NEXT));
    fb.op(Instruction::LocalTee(ep));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::BrIf(1));

    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::I32Load(mem_i32(8)));
    fb.op(Instruction::I32Const(0x85EB_CA6Bu32 as i32));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::LocalTee(eh));
    fb.op(Instruction::LocalGet(eh));
    fb.op(Instruction::I32Const(15));
    fb.op(Instruction::I32ShrU);
    fb.op(Instruction::I32Xor);
    fb.op(Instruction::LocalGet(acc));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(acc));

    fb.op(Instruction::Br(0));
  }
  fb.op(Instruction::End);
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(cursor));
  fb.op(Instruction::Call(FN_FREE));
  fb.op(Instruction::LocalGet(acc));
  fb.finish()
}

/// `$hamt_map_hash(map_ptr: i32) -> i32`:
/// Order-independent commutative structural hash over all `(key, val)` pairs in `map_ptr`.
pub(in crate::perceus_codegen) fn build_rt_hamt_map_hash() -> Function {
  // Param: 0=map_ptr
  let mut fb = RawFnBuilder::new(1);
  let map_ptr = 0u32;
  let acc = fb.alloc_i32();
  let cursor = fb.alloc_i32();
  let ep = fb.alloc_i32();
  let kh = fb.alloc_i32();

  fb.op(Instruction::LocalGet(map_ptr));
  fb.op(Instruction::I32Load(mem_i32(8)));
  fb.op(Instruction::I32Const(0x5A82_7999));
  fb.op(Instruction::I32Mul);
  fb.op(Instruction::LocalSet(acc));

  fb.op(Instruction::LocalGet(map_ptr));
  fb.op(Instruction::Call(FN_HAMT_ITER_INIT));
  fb.op(Instruction::LocalTee(cursor));
  fb.op(Instruction::I32Eqz);
  fb.op(Instruction::If(BlockType::Empty));
  fb.op(Instruction::LocalGet(acc));
  fb.op(Instruction::Return);
  fb.op(Instruction::End);

  fb.op(Instruction::Block(BlockType::Empty));
  fb.op(Instruction::Loop(BlockType::Empty));
  {
    fb.op(Instruction::LocalGet(cursor));
    fb.op(Instruction::Call(FN_HAMT_ITER_NEXT));
    fb.op(Instruction::LocalTee(ep));
    fb.op(Instruction::I32Eqz);
    fb.op(Instruction::BrIf(1));

    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::I32Load(mem_i32(16)));
    fb.op(Instruction::I32Const(0xCC9E_2D51u32 as i32));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::LocalSet(kh));

    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::I64Load(mem_i64(8)));
    fb.op(Instruction::LocalGet(ep));
    fb.op(Instruction::I32Load(mem_i32(20)));
    fb.op(Instruction::I32Const(8));
    fb.op(Instruction::I32ShrU);
    fb.op(Instruction::I32Const(0xFF));
    fb.op(Instruction::I32And);
    fb.op(Instruction::Call(FN_HAMT_VAL_HASH));
    fb.op(Instruction::I32Const(0x1B87_3593));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::LocalGet(kh));
    fb.op(Instruction::I32Xor);
    fb.op(Instruction::I32Const(0xC2B2_AE35u32 as i32));
    fb.op(Instruction::I32Mul);
    fb.op(Instruction::LocalTee(kh));
    fb.op(Instruction::LocalGet(kh));
    fb.op(Instruction::I32Const(16));
    fb.op(Instruction::I32ShrU);
    fb.op(Instruction::I32Xor);
    fb.op(Instruction::LocalGet(acc));
    fb.op(Instruction::I32Add);
    fb.op(Instruction::LocalSet(acc));

    fb.op(Instruction::Br(0));
  }
  fb.op(Instruction::End);
  fb.op(Instruction::End);

  fb.op(Instruction::LocalGet(cursor));
  fb.op(Instruction::Call(FN_FREE));
  fb.op(Instruction::LocalGet(acc));
  fb.finish()
}
