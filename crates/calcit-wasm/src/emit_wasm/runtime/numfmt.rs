//! Number-to-string, radix formatting, and Eisel-Lemire + exact float parsing helpers.

use super::super::*;
use super::*;
use wasm_encoder::BlockType;

/// `__rt_f64_to_str(value: f64) → f64` (logical string pointer)
/// Converts a number to a heap-allocated string.
/// Handles every finite f64 and the language's special values.
pub(in crate::emit_wasm) fn emit_f64_const_text(b: &mut Vec<Instruction<'static>>, text: &str, string_tag: i32) {
  let padded_len = (text.len() + 7) & !7;
  b.extend([
    Instruction::GlobalGet(HEAP_PTR_GLOBAL),
    Instruction::LocalTee(11),
    Instruction::I32Const(HEAP_MAGIC),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(11),
    Instruction::I32Const(4),
    Instruction::I32Add,
    Instruction::I32Const(string_tag),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(11),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalTee(7),
    Instruction::F64Const(Ieee64::from(text.len() as f64)),
    Instruction::F64Store(mem_arg_f64(0)),
  ]);
  for (offset, byte) in text.bytes().enumerate() {
    b.extend([
      Instruction::LocalGet(7),
      Instruction::I32Const(8 + offset as i32),
      Instruction::I32Add,
      Instruction::I32Const(byte as i32),
      Instruction::I32Store8(mem_arg_byte(0)),
    ]);
  }
  b.extend([
    Instruction::LocalGet(11),
    Instruction::I32Const((16 + padded_len) as i32),
    Instruction::I32Add,
    Instruction::GlobalSet(HEAP_PTR_GLOBAL),
    Instruction::LocalGet(7),
    Instruction::F64ConvertI32U,
    Instruction::Return,
  ]);
}

pub(in crate::emit_wasm) fn build_rt_f64_to_str(string_tag: i32, ryu_format_idx: u32) -> CompiledFn {
  // param 0: value (f64)
  // locals: 1=raw_i64(i64), 2=neg(i32), 3=abs_i64(i64), 4=ndigits(i32),
  //          5=tmp_i64(i64), 6=payload(i32), 7=str_ptr(i32), 8=content(i32),
  //          9=pos(i32), 10=digit(i32), 11=raw_base(i32)
  let mut b = Vec::new();

  // Preserve native spelling for non-finite values and signed zero.
  b.extend([
    Instruction::LocalGet(0),
    Instruction::LocalGet(0),
    Instruction::F64Ne,
    Instruction::If(BlockType::Empty),
  ]);
  emit_f64_const_text(&mut b, "NaN", string_tag);
  b.push(Instruction::End);
  for (value, text) in [(f64::INFINITY, "inf"), (f64::NEG_INFINITY, "-inf")] {
    b.extend([
      Instruction::LocalGet(0),
      Instruction::F64Const(Ieee64::from(value)),
      Instruction::F64Eq,
      Instruction::If(BlockType::Empty),
    ]);
    emit_f64_const_text(&mut b, text, string_tag);
    b.push(Instruction::End);
  }
  b.extend([
    Instruction::LocalGet(0),
    Instruction::I64ReinterpretF64,
    Instruction::I64Const(i64::MIN),
    Instruction::I64Eq,
    Instruction::If(BlockType::Empty),
  ]);
  emit_f64_const_text(&mut b, "-0", string_tag);
  b.extend([Instruction::End, Instruction::LocalGet(0)]);

  // Preserve the cheap integer path; all other finite values use the pinned
  // shortest-decimal formatter and the same canonical expansion as native.
  b.push(Instruction::F64Floor);
  b.push(Instruction::LocalGet(0));
  b.push(Instruction::F64Eq);
  b.push(Instruction::LocalGet(0));
  b.push(Instruction::F64Const(Ieee64::from(-9007199254740992.0f64)));
  b.push(Instruction::F64Ge);
  b.push(Instruction::I32And);
  b.push(Instruction::LocalGet(0));
  b.push(Instruction::F64Const(Ieee64::from(9007199254740992.0f64)));
  b.push(Instruction::F64Le);
  b.push(Instruction::I32And);
  b.push(Instruction::LocalGet(0));
  b.push(Instruction::I64ReinterpretF64);
  b.push(Instruction::I64Const(i64::MIN));
  b.push(Instruction::I64Ne);
  b.push(Instruction::I32And);
  b.push(Instruction::If(wasm_encoder::BlockType::Result(wasm_encoder::ValType::F64)));
  // --- integer branch ---

  // neg = value < 0.0 ? 1 : 0
  b.push(Instruction::LocalGet(0));
  b.push(Instruction::F64Const(Ieee64::from(0.0f64)));
  b.push(Instruction::F64Lt);
  b.push(Instruction::LocalSet(2)); // neg

  // raw_i64 = i64.trunc_f64_s(value)
  b.push(Instruction::LocalGet(0));
  b.push(Instruction::I64TruncF64S);
  b.push(Instruction::LocalSet(1)); // raw_i64

  // abs_i64 = neg ? -raw_i64 : raw_i64
  b.push(Instruction::LocalGet(2));
  b.push(Instruction::If(wasm_encoder::BlockType::Empty));
  b.push(Instruction::I64Const(0));
  b.push(Instruction::LocalGet(1));
  b.push(Instruction::I64Sub);
  b.push(Instruction::LocalSet(3));
  b.push(Instruction::Else);
  b.push(Instruction::LocalGet(1));
  b.push(Instruction::LocalSet(3));
  b.push(Instruction::End);

  // Count digits: ndigits = 0; tmp = abs_i64; do { ndigits++; tmp /= 10; } while tmp != 0
  b.push(Instruction::I32Const(0));
  b.push(Instruction::LocalSet(4)); // ndigits = 0
  b.push(Instruction::LocalGet(3));
  b.push(Instruction::LocalSet(5)); // tmp = abs_i64

  b.push(Instruction::Block(wasm_encoder::BlockType::Empty));
  b.push(Instruction::Loop(wasm_encoder::BlockType::Empty));
  // ndigits++
  b.push(Instruction::LocalGet(4));
  b.push(Instruction::I32Const(1));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalSet(4));
  // tmp /= 10
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I64Const(10));
  b.push(Instruction::I64DivU);
  b.push(Instruction::LocalSet(5));
  // if tmp == 0: break
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I64Eqz);
  b.push(Instruction::BrIf(1));
  b.push(Instruction::Br(0));
  b.push(Instruction::End);
  b.push(Instruction::End);

  // total_len = ndigits + (neg ? 1 : 0)
  // payload = 8 (byte_len f64) + total_len rounded up to 8 bytes
  // Compute total_len
  b.push(Instruction::LocalGet(4)); // ndigits
  b.push(Instruction::LocalGet(2)); // neg flag (0 or 1)
  b.push(Instruction::I32Add); // total_len

  // payload = total_len (round up to 8): (total_len + 7) & ~7
  b.push(Instruction::I32Const(7));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(-8i32));
  b.push(Instruction::I32And);
  b.push(Instruction::I32Const(8));
  b.push(Instruction::I32Add); // payload = 8 + padded_total_len
  b.push(Instruction::LocalSet(6)); // payload

  // Allocate string: raw_base = HEAP_PTR_GLOBAL
  b.push(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  b.push(Instruction::LocalTee(11)); // raw_base
  // Write HEAP_MAGIC at raw_base
  b.push(Instruction::I32Const(HEAP_MAGIC));
  b.push(Instruction::I32Store(mem_arg_i32(0)));
  // Write string_tag at raw_base+4
  b.push(Instruction::LocalGet(11));
  b.push(Instruction::I32Const(4));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(string_tag));
  b.push(Instruction::I32Store(mem_arg_i32(0)));
  // str_ptr = raw_base + 8
  b.push(Instruction::LocalGet(11));
  b.push(Instruction::I32Const(8));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalSet(7)); // str_ptr (logical)
  // content = str_ptr + 8 (after byte_len slot)
  b.push(Instruction::LocalGet(7));
  b.push(Instruction::I32Const(8));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalSet(8)); // content base
  // Advance heap_ptr by payload
  b.push(Instruction::LocalGet(11));
  b.push(Instruction::I32Const(8));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalGet(6));
  b.push(Instruction::I32Add);
  b.push(Instruction::GlobalSet(HEAP_PTR_GLOBAL));

  // Write byte_len = total_len (ndigits + neg) at str_ptr+0
  b.push(Instruction::LocalGet(7));
  b.push(Instruction::LocalGet(4)); // ndigits
  b.push(Instruction::LocalGet(2)); // neg
  b.push(Instruction::I32Add); // total_len
  b.push(Instruction::F64ConvertI32U);
  b.push(Instruction::F64Store(mem_arg_f64(0)));

  // Write '-' at content[0] if neg
  b.push(Instruction::LocalGet(2));
  b.push(Instruction::If(wasm_encoder::BlockType::Empty));
  b.push(Instruction::LocalGet(8)); // content addr
  b.push(Instruction::I32Const(b'-' as i32));
  b.push(Instruction::I32Store8(mem_arg_byte(0)));
  b.push(Instruction::End);

  // Write digits right-to-left, pos starts at (neg + ndigits - 1)
  // pos = neg + ndigits - 1
  b.push(Instruction::LocalGet(2)); // neg
  b.push(Instruction::LocalGet(4)); // ndigits
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(1));
  b.push(Instruction::I32Sub);
  b.push(Instruction::LocalSet(9)); // pos

  // tmp = abs_i64 again
  b.push(Instruction::LocalGet(3));
  b.push(Instruction::LocalSet(5));

  // Loop: write digits from least significant to most significant (right to left)
  b.push(Instruction::Block(wasm_encoder::BlockType::Empty));
  b.push(Instruction::Loop(wasm_encoder::BlockType::Empty));
  // digit = tmp % 10
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I64Const(10));
  b.push(Instruction::I64RemU);
  b.push(Instruction::I32WrapI64);
  b.push(Instruction::LocalSet(10)); // digit
  // content[pos] = '0' + digit
  b.push(Instruction::LocalGet(8)); // content base
  b.push(Instruction::LocalGet(9)); // pos
  b.push(Instruction::I32Add); // content + pos
  b.push(Instruction::LocalGet(10)); // digit
  b.push(Instruction::I32Const(b'0' as i32));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Store8(mem_arg_byte(0)));
  // pos--
  b.push(Instruction::LocalGet(9));
  b.push(Instruction::I32Const(1));
  b.push(Instruction::I32Sub);
  b.push(Instruction::LocalSet(9));
  // tmp /= 10
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I64Const(10));
  b.push(Instruction::I64DivU);
  b.push(Instruction::LocalSet(5));
  // if tmp == 0: break
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I64Eqz);
  b.push(Instruction::BrIf(1));
  b.push(Instruction::Br(0));
  b.push(Instruction::End);
  b.push(Instruction::End);

  // return str_ptr as f64 — leave on stack
  b.push(Instruction::LocalGet(7));
  b.push(Instruction::F64ConvertI32U);
  b.push(Instruction::Else);
  // The helper writes into reserved scratch memory, outside the heap. The
  // longest expanded f64 uses 327 bytes; 400 is the helper's ABI bound.
  b.extend([
    Instruction::LocalGet(0),
    Instruction::I32Const(number_format::NUMBER_SCRATCH),
    Instruction::Call(ryu_format_idx),
    Instruction::LocalTee(12),
    Instruction::I32Const(400),
    Instruction::I32GtU,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    // payload = 8-byte length slot + padded UTF-8 bytes.
    Instruction::LocalGet(12),
    Instruction::I32Const(7),
    Instruction::I32Add,
    Instruction::I32Const(-8),
    Instruction::I32And,
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalSet(13),
    Instruction::GlobalGet(HEAP_PTR_GLOBAL),
    Instruction::LocalTee(11),
    Instruction::I32Const(HEAP_MAGIC),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(11),
    Instruction::I32Const(4),
    Instruction::I32Add,
    Instruction::I32Const(string_tag),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(11),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalTee(7),
    Instruction::LocalGet(12),
    Instruction::F64ConvertI32U,
    Instruction::F64Store(mem_arg_f64(0)),
    Instruction::LocalGet(7),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::I32Const(number_format::NUMBER_SCRATCH),
    Instruction::LocalGet(12),
    Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 },
    Instruction::LocalGet(11),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalGet(13),
    Instruction::I32Add,
    Instruction::GlobalSet(HEAP_PTR_GLOBAL),
    Instruction::LocalGet(7),
    Instruction::F64ConvertI32U,
  ]);

  b.push(Instruction::End);

  CompiledFn {
    export_name: None,
    params: vec![ValType::F64],
    results: vec![ValType::F64],
    locals: vec![
      ValType::I64, // raw_i64 (1)
      ValType::I32, // neg (2)
      ValType::I64, // abs_i64 (3)
      ValType::I32, // ndigits (4)
      ValType::I64, // tmp_i64 (5)
      ValType::I32, // payload (6)
      ValType::I32, // str_ptr (7)
      ValType::I32, // content (8)
      ValType::I32, // pos (9)
      ValType::I32, // digit (10)
      ValType::I32, // raw_base (11)
      ValType::I32, // canonical_len (12)
      ValType::I32, // ryu_payload (13)
    ],
    instructions: b,
  }
}

/// `__rt_number_format(value: f64, decimals: f64) -> f64`
///
/// Formats `value` with `decimals` (integer `0..=100`) decimal places using exact
/// IEEE-754 half-away-from-zero rounding, matching native `&number:format`.
pub(in crate::emit_wasm) fn build_rt_number_format(string_tag: i32, format_f64_fixed_idx: u32, arena_alloc_idx: u32) -> CompiledFn {
  // params: 0=value(f64), 1=decimals(f64)
  // locals: 2=dec_i32(i32), 3=len(i32), 4=padded(i32), 5=alloc_size(i32),
  //         6=raw_base(i32), 7=str_ptr(i32)
  let instructions = vec![
    // Validate decimals is an integer in 0..=100; trap otherwise.
    Instruction::LocalGet(1),
    Instruction::F64Const(Ieee64::from(0.0f64)),
    Instruction::F64Ge,
    Instruction::LocalGet(1),
    Instruction::F64Const(Ieee64::from(100.0f64)),
    Instruction::F64Le,
    Instruction::I32And,
    Instruction::LocalGet(1),
    Instruction::F64Trunc,
    Instruction::LocalGet(1),
    Instruction::F64Eq,
    Instruction::I32And,
    Instruction::I32Eqz,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(1),
    Instruction::I32TruncF64S,
    Instruction::LocalSet(2),
    Instruction::LocalGet(0),
    Instruction::LocalGet(2),
    Instruction::I32Const(number_format::NUMBER_SCRATCH),
    Instruction::Call(format_f64_fixed_idx),
    Instruction::LocalTee(3),
    Instruction::I32Const(number_format::NUMBER_SCRATCH_LIMIT),
    Instruction::I32GtU,
    Instruction::If(BlockType::Empty),
    Instruction::Unreachable,
    Instruction::End,
    Instruction::LocalGet(3),
    Instruction::I32Const(7),
    Instruction::I32Add,
    Instruction::I32Const(-8),
    Instruction::I32And,
    Instruction::LocalSet(4),
    Instruction::I32Const(16),
    Instruction::LocalGet(4),
    Instruction::I32Add,
    Instruction::LocalTee(5),
    Instruction::Call(arena_alloc_idx),
    Instruction::LocalSet(6),
    Instruction::LocalGet(6),
    Instruction::I32Const(HEAP_MAGIC),
    Instruction::I32Store(mem_arg_i32(0)),
    Instruction::LocalGet(6),
    Instruction::I32Const(string_tag),
    Instruction::I32Store(mem_arg_i32(4)),
    Instruction::LocalGet(6),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::LocalTee(7),
    Instruction::LocalGet(3),
    Instruction::F64ConvertI32U,
    Instruction::F64Store(mem_arg_f64(0)),
    Instruction::LocalGet(7),
    Instruction::I32Const(8),
    Instruction::I32Add,
    Instruction::I32Const(number_format::NUMBER_SCRATCH),
    Instruction::LocalGet(3),
    Instruction::MemoryCopy { dst_mem: 0, src_mem: 0 },
    Instruction::LocalGet(7),
    Instruction::F64ConvertI32U,
  ];
  CompiledFn {
    export_name: None,
    params: vec![ValType::F64, ValType::F64],
    results: vec![ValType::F64],
    locals: vec![ValType::I32; 6],
    instructions,
  }
}

/// `__rt_display_by(value: f64, radix: f64) -> f64`
///
/// Converts `value` (a non-negative safe integer) to a string in radix 2, 8 or 16,
/// prefixed with "0b", "0o" or "0x". Other values or radixes trap.
#[allow(clippy::vec_init_then_push)]
pub(in crate::emit_wasm) fn build_rt_display_by(string_tag: i32) -> CompiledFn {
  // params: 0=value(f64), 1=radix(f64)
  // locals (allocated manually to match flat vec):
  //   2=radix_i64(i64), 3=is_neg(i32), 4=abs_i64(i64), 5=tmp_i64(i64),
  //   6=ndigits(i32), 7=prefix_len(i32), 8=total_len(i32), 9=padded(i32),
  //   10=str_ptr(i32), 11=content(i32), 12=digit_pos(i32), 13=digit(i32),
  //   14=raw_base(i32), 15=ch(i32), 16=payload(i32)
  let mut b: Vec<Instruction> = Vec::new();

  // Domain (docs/data/number.md): value is a non-negative safe integer and radix is 2, 8 or 16;
  // anything else traps where native and JS raise an error.
  b.push(Instruction::LocalGet(0));
  b.push(Instruction::F64Trunc);
  b.push(Instruction::LocalGet(0));
  b.push(Instruction::F64Ne); // fractional or NaN
  b.push(Instruction::LocalGet(0));
  b.push(Instruction::F64Const(Ieee64::from(0.0f64)));
  b.push(Instruction::F64Lt);
  b.push(Instruction::I32Or);
  b.push(Instruction::LocalGet(0));
  b.push(Instruction::F64Const(Ieee64::from(9_007_199_254_740_991.0f64)));
  b.push(Instruction::F64Gt);
  b.push(Instruction::I32Or);
  for radix in [2.0f64, 8.0, 16.0] {
    b.push(Instruction::LocalGet(1));
    b.push(Instruction::F64Const(Ieee64::from(radix)));
    b.push(Instruction::F64Ne);
  }
  b.push(Instruction::I32And);
  b.push(Instruction::I32And);
  b.push(Instruction::I32Or);
  b.push(Instruction::If(wasm_encoder::BlockType::Empty));
  b.push(Instruction::Unreachable);
  b.push(Instruction::End);

  // radix_i64 = i64.trunc_f64_s(radix)
  b.push(Instruction::LocalGet(1)); // radix f64
  b.push(Instruction::I64TruncF64S);
  b.push(Instruction::LocalSet(2)); // radix_i64

  // is_neg = value < 0.0 ? 1 : 0
  b.push(Instruction::LocalGet(0));
  b.push(Instruction::F64Const(Ieee64::from(0.0f64)));
  b.push(Instruction::F64Lt);
  b.push(Instruction::LocalSet(3)); // is_neg

  // abs_i64 = trunc(value) in i64, then abs
  b.push(Instruction::LocalGet(0));
  b.push(Instruction::I64TruncF64S);
  b.push(Instruction::LocalSet(5)); // tmp = signed i64(value)
  // abs: if is_neg, negate
  b.push(Instruction::LocalGet(3));
  b.push(Instruction::If(wasm_encoder::BlockType::Empty));
  b.push(Instruction::I64Const(0));
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I64Sub);
  b.push(Instruction::LocalSet(4)); // abs_i64
  b.push(Instruction::Else);
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::LocalSet(4));
  b.push(Instruction::End);

  // Count ndigits: loop { ndigits++; tmp /= radix; } while tmp != 0
  b.push(Instruction::I32Const(0));
  b.push(Instruction::LocalSet(6)); // ndigits = 0
  b.push(Instruction::LocalGet(4));
  b.push(Instruction::LocalSet(5)); // tmp = abs_i64

  b.push(Instruction::Block(wasm_encoder::BlockType::Empty));
  b.push(Instruction::Loop(wasm_encoder::BlockType::Empty));
  b.push(Instruction::LocalGet(6));
  b.push(Instruction::I32Const(1));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalSet(6)); // ndigits++
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::LocalGet(2)); // radix_i64
  b.push(Instruction::I64DivU);
  b.push(Instruction::LocalSet(5)); // tmp /= radix
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I64Eqz);
  b.push(Instruction::BrIf(1)); // break if tmp == 0
  b.push(Instruction::Br(0));
  b.push(Instruction::End);
  b.push(Instruction::End);

  // prefix_len: 2 if radix ∈ {2,8,16}, else 0
  b.push(Instruction::I32Const(0));
  b.push(Instruction::LocalSet(7)); // prefix_len = 0
  // if radix == 2 || radix == 8 || radix == 16
  b.push(Instruction::LocalGet(1));
  b.push(Instruction::F64Const(Ieee64::from(2.0f64)));
  b.push(Instruction::F64Eq);
  b.push(Instruction::LocalGet(1));
  b.push(Instruction::F64Const(Ieee64::from(8.0f64)));
  b.push(Instruction::F64Eq);
  b.push(Instruction::I32Or);
  b.push(Instruction::LocalGet(1));
  b.push(Instruction::F64Const(Ieee64::from(16.0f64)));
  b.push(Instruction::F64Eq);
  b.push(Instruction::I32Or);
  b.push(Instruction::If(wasm_encoder::BlockType::Empty));
  b.push(Instruction::I32Const(2));
  b.push(Instruction::LocalSet(7)); // prefix_len = 2
  b.push(Instruction::End);

  // total_len = is_neg + prefix_len + ndigits
  b.push(Instruction::LocalGet(3)); // is_neg
  b.push(Instruction::LocalGet(7)); // prefix_len
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalGet(6)); // ndigits
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalSet(8)); // total_len

  // padded = (total_len + 7) & ~7
  b.push(Instruction::LocalGet(8));
  b.push(Instruction::I32Const(7));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(-8i32));
  b.push(Instruction::I32And);
  b.push(Instruction::LocalSet(9)); // padded

  // payload = 8 (byte_len f64) + padded
  b.push(Instruction::I32Const(8));
  b.push(Instruction::LocalGet(9));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalSet(16)); // payload

  // Allocate string: raw_base = HEAP_PTR_GLOBAL
  b.push(Instruction::GlobalGet(HEAP_PTR_GLOBAL));
  b.push(Instruction::LocalTee(14)); // raw_base
  b.push(Instruction::I32Const(HEAP_MAGIC));
  b.push(Instruction::I32Store(mem_arg_i32(0)));
  b.push(Instruction::LocalGet(14));
  b.push(Instruction::I32Const(4));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(string_tag));
  b.push(Instruction::I32Store(mem_arg_i32(0)));
  // str_ptr = raw_base + 8
  b.push(Instruction::LocalGet(14));
  b.push(Instruction::I32Const(8));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalSet(10)); // str_ptr (logical)
  // content = str_ptr + 8
  b.push(Instruction::LocalGet(10));
  b.push(Instruction::I32Const(8));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalSet(11)); // content
  // Advance heap_ptr: raw_base + 8 + payload
  b.push(Instruction::LocalGet(14));
  b.push(Instruction::I32Const(8));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalGet(16));
  b.push(Instruction::I32Add);
  b.push(Instruction::GlobalSet(HEAP_PTR_GLOBAL));

  // Write byte_len at str_ptr+0
  b.push(Instruction::LocalGet(10));
  b.push(Instruction::LocalGet(8)); // total_len
  b.push(Instruction::F64ConvertI32U);
  b.push(Instruction::F64Store(mem_arg_f64(0)));

  // Write '-' if is_neg (content[0] = '-')
  b.push(Instruction::LocalGet(3)); // is_neg
  b.push(Instruction::If(wasm_encoder::BlockType::Empty));
  b.push(Instruction::LocalGet(11));
  b.push(Instruction::I32Const(b'-' as i32));
  b.push(Instruction::I32Store8(mem_arg_byte(0)));
  b.push(Instruction::End);

  // Write prefix bytes: current byte offset = is_neg (0 or 1)
  // pos = is_neg  (i32 local 12 reused as write-cursor for prefix/digit region)
  b.push(Instruction::LocalGet(3)); // is_neg as starting byte offset
  b.push(Instruction::LocalSet(12)); // digit_pos = is_neg (cursor)

  // if radix == 2: content[cursor]='0', content[cursor+1]='b'; cursor+=2
  b.push(Instruction::LocalGet(1));
  b.push(Instruction::F64Const(Ieee64::from(2.0f64)));
  b.push(Instruction::F64Eq);
  b.push(Instruction::If(wasm_encoder::BlockType::Empty));
  b.push(Instruction::LocalGet(11));
  b.push(Instruction::LocalGet(12));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(b'0' as i32));
  b.push(Instruction::I32Store8(mem_arg_byte(0)));
  b.push(Instruction::LocalGet(11));
  b.push(Instruction::LocalGet(12));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(1));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(b'b' as i32));
  b.push(Instruction::I32Store8(mem_arg_byte(0)));
  b.push(Instruction::LocalGet(12));
  b.push(Instruction::I32Const(2));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalSet(12));
  b.push(Instruction::End);

  // if radix == 8: prefix "0o"
  b.push(Instruction::LocalGet(1));
  b.push(Instruction::F64Const(Ieee64::from(8.0f64)));
  b.push(Instruction::F64Eq);
  b.push(Instruction::If(wasm_encoder::BlockType::Empty));
  b.push(Instruction::LocalGet(11));
  b.push(Instruction::LocalGet(12));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(b'0' as i32));
  b.push(Instruction::I32Store8(mem_arg_byte(0)));
  b.push(Instruction::LocalGet(11));
  b.push(Instruction::LocalGet(12));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(1));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(b'o' as i32));
  b.push(Instruction::I32Store8(mem_arg_byte(0)));
  b.push(Instruction::LocalGet(12));
  b.push(Instruction::I32Const(2));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalSet(12));
  b.push(Instruction::End);

  // if radix == 16: prefix "0x"
  b.push(Instruction::LocalGet(1));
  b.push(Instruction::F64Const(Ieee64::from(16.0f64)));
  b.push(Instruction::F64Eq);
  b.push(Instruction::If(wasm_encoder::BlockType::Empty));
  b.push(Instruction::LocalGet(11));
  b.push(Instruction::LocalGet(12));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(b'0' as i32));
  b.push(Instruction::I32Store8(mem_arg_byte(0)));
  b.push(Instruction::LocalGet(11));
  b.push(Instruction::LocalGet(12));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(1));
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(b'x' as i32));
  b.push(Instruction::I32Store8(mem_arg_byte(0)));
  b.push(Instruction::LocalGet(12));
  b.push(Instruction::I32Const(2));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalSet(12));
  b.push(Instruction::End);

  // Now write digits right-to-left starting at content[cursor + ndigits - 1]
  // digit_pos = cursor + ndigits - 1
  b.push(Instruction::LocalGet(12)); // cursor (after prefix)
  b.push(Instruction::LocalGet(6)); // ndigits
  b.push(Instruction::I32Add);
  b.push(Instruction::I32Const(1));
  b.push(Instruction::I32Sub);
  b.push(Instruction::LocalSet(12)); // digit_pos (rightmost digit byte offset)

  // tmp = abs_i64
  b.push(Instruction::LocalGet(4));
  b.push(Instruction::LocalSet(5));

  // Loop: write digits right to left
  b.push(Instruction::Block(wasm_encoder::BlockType::Empty));
  b.push(Instruction::Loop(wasm_encoder::BlockType::Empty));
  // digit = i32(tmp % radix_i64)
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::LocalGet(2)); // radix_i64
  b.push(Instruction::I64RemU);
  b.push(Instruction::I32WrapI64);
  b.push(Instruction::LocalSet(13)); // digit
  // ch = digit < 10 ? '0' + digit : 'a' + digit - 10
  b.push(Instruction::LocalGet(13));
  b.push(Instruction::I32Const(10));
  b.push(Instruction::I32LtU);
  b.push(Instruction::If(wasm_encoder::BlockType::Empty));
  b.push(Instruction::LocalGet(13));
  b.push(Instruction::I32Const(b'0' as i32));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalSet(15)); // ch = '0' + digit
  b.push(Instruction::Else);
  b.push(Instruction::LocalGet(13));
  b.push(Instruction::I32Const(b'a' as i32 - 10));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalSet(15)); // ch = 'a' + digit - 10
  b.push(Instruction::End);
  // content[digit_pos] = ch
  b.push(Instruction::LocalGet(11));
  b.push(Instruction::LocalGet(12));
  b.push(Instruction::I32Add);
  b.push(Instruction::LocalGet(15));
  b.push(Instruction::I32Store8(mem_arg_byte(0)));
  // digit_pos--
  b.push(Instruction::LocalGet(12));
  b.push(Instruction::I32Const(1));
  b.push(Instruction::I32Sub);
  b.push(Instruction::LocalSet(12));
  // tmp /= radix
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::LocalGet(2));
  b.push(Instruction::I64DivU);
  b.push(Instruction::LocalSet(5));
  // break if tmp == 0
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I64Eqz);
  b.push(Instruction::BrIf(1));
  b.push(Instruction::Br(0));
  b.push(Instruction::End);
  b.push(Instruction::End);

  // return str_ptr as f64
  b.push(Instruction::LocalGet(10));
  b.push(Instruction::F64ConvertI32U);

  CompiledFn {
    export_name: None,
    params: vec![ValType::F64, ValType::F64],
    results: vec![ValType::F64],
    locals: vec![
      ValType::I64, // radix_i64 (2)
      ValType::I32, // is_neg (3)
      ValType::I64, // abs_i64 (4)
      ValType::I64, // tmp_i64 (5)
      ValType::I32, // ndigits (6)
      ValType::I32, // prefix_len (7)
      ValType::I32, // total_len (8)
      ValType::I32, // padded (9)
      ValType::I32, // str_ptr (10)
      ValType::I32, // content (11)
      ValType::I32, // digit_pos / cursor (12)
      ValType::I32, // digit (13)
      ValType::I32, // raw_base (14)
      ValType::I32, // ch (15)
      ValType::I32, // payload (16)
    ],
    instructions: b,
  }
}

pub(in crate::emit_wasm) use crate::number_parse::{build_rt_bigint_mul_add, build_rt_parse_float, build_rt_parse_float_valid};

/// `__rt_parse_float_exact_midpoint(content: i32, byte_len: i32, start_i: i32, explicit_exp: i32, bits_low: i64) -> f64`
///
/// Compares the full decimal mantissa (up to 768 significant digits plus sticky)
/// against the exact binary64 midpoint between `bits_low` and `bits_low + 1`.
pub(in crate::emit_wasm) fn build_rt_parse_float_exact_midpoint(bigint_mul_add_idx: u32) -> CompiledFn {
  crate::number_parse::build_rt_parse_float_midpoint_with_scratch(bigint_mul_add_idx, |b, lhs_ptr| {
    let scratch_size = b.alloc_i64();
    let managed_zero = b.alloc_i64();
    b.emit(Instruction::I64Const(1024));
    b.emit(Instruction::LocalSet(scratch_size));
    b.emit(Instruction::I64Const(0));
    b.emit(Instruction::LocalSet(managed_zero));
    rt_emit_reserve_scratch(b, scratch_size, managed_zero, lhs_ptr);
  })
}
