//! 128-bit mantissa arithmetic, decimal digit accumulation, scaling, and f64 rounding.

use wasm_encoder::{BlockType, Ieee64, Instruction};

use crate::compiled_fn::RuntimeFnBuilder;

#[derive(Clone, Copy)]
pub(super) struct ParseFloatLocals {
  pub(super) hi: u32,
  pub(super) lo: u32,
  pub(super) tz_count: u32,
  pub(super) sig_digits: u32,
  pub(super) sticky: u32,
  pub(super) exp10: u32,
  pub(super) exp2: u32,
  pub(super) digit: u32,
  pub(super) t_lo: u32,
  pub(super) t_hi: u32,
  pub(super) t2_lo: u32,
  pub(super) t2_hi: u32,
  pub(super) rem: u32,
  pub(super) shift: u32,
}

pub(super) fn rt_emit_u128_mul10_add(b: &mut RuntimeFnBuilder, locs: &ParseFloatLocals, add_digit: Option<u32>) {
  // Compute `(hi, lo) * 8` and `(hi, lo) * 2` without overflow (`sig_digits < 38`).
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(3));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalSet(locs.t_lo));
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Const(3));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(61));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::I64Or);
  b.emit(Instruction::LocalSet(locs.t_hi));

  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalSet(locs.t2_lo));
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(63));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::I64Or);
  b.emit(Instruction::LocalSet(locs.t2_hi));

  b.emit(Instruction::LocalGet(locs.t_lo));
  b.emit(Instruction::LocalGet(locs.t2_lo));
  b.emit(Instruction::I64Add);
  b.emit(Instruction::LocalSet(locs.lo));

  // Add optional digit `add_digit` and accumulate both 64-bit carries into `hi`.
  b.emit(Instruction::LocalGet(locs.t_hi));
  b.emit(Instruction::LocalGet(locs.t2_hi));
  b.emit(Instruction::I64Add);
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::LocalGet(locs.t_lo));
  b.emit(Instruction::I64LtU);
  b.emit(Instruction::I64ExtendI32U);
  b.emit(Instruction::I64Add);
  if let Some(digit) = add_digit {
    b.emit(Instruction::LocalSet(locs.hi));
    b.emit(Instruction::LocalGet(locs.lo));
    b.emit(Instruction::LocalSet(locs.t_lo));
    b.emit(Instruction::LocalGet(locs.t_lo));
    b.emit(Instruction::LocalGet(digit));
    b.emit(Instruction::I64ExtendI32U);
    b.emit(Instruction::I64Add);
    b.emit(Instruction::LocalSet(locs.lo));
    b.emit(Instruction::LocalGet(locs.hi));
    b.emit(Instruction::LocalGet(locs.lo));
    b.emit(Instruction::LocalGet(locs.t_lo));
    b.emit(Instruction::I64LtU);
    b.emit(Instruction::I64ExtendI32U);
    b.emit(Instruction::I64Add);
  }
  b.emit(Instruction::LocalSet(locs.hi));
}

pub(super) fn rt_emit_u128_decimal_digit(b: &mut RuntimeFnBuilder, locs: &ParseFloatLocals, in_frac: bool) {
  b.emit(Instruction::LocalGet(locs.sig_digits));
  b.emit(Instruction::I32Eqz);
  b.emit(Instruction::LocalGet(locs.digit));
  b.emit(Instruction::I32Eqz);
  b.emit(Instruction::I32And);
  b.emit(Instruction::If(BlockType::Empty));
  if in_frac {
    b.emit(Instruction::LocalGet(locs.exp10));
    b.emit(Instruction::I32Const(-10_000_000));
    b.emit(Instruction::I32GtS);
    b.emit(Instruction::If(BlockType::Empty));
    b.emit(Instruction::LocalGet(locs.exp10));
    b.emit(Instruction::I32Const(1));
    b.emit(Instruction::I32Sub);
    b.emit(Instruction::LocalSet(locs.exp10));
    b.emit(Instruction::End);
  }
  b.emit(Instruction::Else);
  b.emit(Instruction::LocalGet(locs.digit));
  b.emit(Instruction::I32Eqz);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(locs.tz_count));
  b.emit(Instruction::I32Const(10_000_000));
  b.emit(Instruction::I32LtS);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(locs.tz_count));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(locs.tz_count));
  b.emit(Instruction::End);
  if !in_frac {
    b.emit(Instruction::LocalGet(locs.exp10));
    b.emit(Instruction::I32Const(10_000_000));
    b.emit(Instruction::I32LtS);
    b.emit(Instruction::If(BlockType::Empty));
    b.emit(Instruction::LocalGet(locs.exp10));
    b.emit(Instruction::I32Const(1));
    b.emit(Instruction::I32Add);
    b.emit(Instruction::LocalSet(locs.exp10));
    b.emit(Instruction::End);
  }
  b.emit(Instruction::Else);
  // Flush pending zeros into the 128-bit significand before appending this non-zero digit.
  b.emit(Instruction::Block(BlockType::Empty));
  b.emit(Instruction::Loop(BlockType::Empty));
  b.emit(Instruction::LocalGet(locs.tz_count));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::I32LeS);
  b.emit(Instruction::LocalGet(locs.sig_digits));
  b.emit(Instruction::I32Const(38));
  b.emit(Instruction::I32GeS);
  b.emit(Instruction::I32Or);
  b.emit(Instruction::BrIf(1));
  rt_emit_u128_mul10_add(b, locs, None);
  b.emit(Instruction::LocalGet(locs.sig_digits));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(locs.sig_digits));
  b.emit(Instruction::LocalGet(locs.tz_count));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::LocalSet(locs.tz_count));
  b.emit(Instruction::LocalGet(locs.exp10));
  b.emit(Instruction::I32Const(-10_000_000));
  b.emit(Instruction::I32GtS);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(locs.exp10));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::LocalSet(locs.exp10));
  b.emit(Instruction::End);
  b.emit(Instruction::Br(0));
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalSet(locs.tz_count));

  b.emit(Instruction::LocalGet(locs.sig_digits));
  b.emit(Instruction::I32Const(38));
  b.emit(Instruction::I32LtS);
  b.emit(Instruction::If(BlockType::Empty));
  rt_emit_u128_mul10_add(b, locs, Some(locs.digit));
  b.emit(Instruction::LocalGet(locs.sig_digits));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(locs.sig_digits));
  if in_frac {
    b.emit(Instruction::LocalGet(locs.exp10));
    b.emit(Instruction::I32Const(-10_000_000));
    b.emit(Instruction::I32GtS);
    b.emit(Instruction::If(BlockType::Empty));
    b.emit(Instruction::LocalGet(locs.exp10));
    b.emit(Instruction::I32Const(1));
    b.emit(Instruction::I32Sub);
    b.emit(Instruction::LocalSet(locs.exp10));
    b.emit(Instruction::End);
  }
  b.emit(Instruction::Else);
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::LocalSet(locs.sticky));
  if !in_frac {
    b.emit(Instruction::LocalGet(locs.exp10));
    b.emit(Instruction::I32Const(10_000_000));
    b.emit(Instruction::I32LtS);
    b.emit(Instruction::If(BlockType::Empty));
    b.emit(Instruction::LocalGet(locs.exp10));
    b.emit(Instruction::I32Const(1));
    b.emit(Instruction::I32Add);
    b.emit(Instruction::LocalSet(locs.exp10));
    b.emit(Instruction::End);
  }
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::End);
}

pub(super) fn rt_emit_u128_normalize(b: &mut RuntimeFnBuilder, locs: &ParseFloatLocals) {
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Eqz);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::LocalSet(locs.hi));
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::LocalSet(locs.lo));
  b.emit(Instruction::LocalGet(locs.exp2));
  b.emit(Instruction::I32Const(64));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::LocalSet(locs.exp2));
  b.emit(Instruction::End);

  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Clz);
  b.emit(Instruction::I32WrapI64);
  b.emit(Instruction::LocalTee(locs.shift));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::I32GtS);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(locs.shift));
  b.emit(Instruction::I64ExtendI32U);
  b.emit(Instruction::LocalSet(locs.t_hi)); // shift as u64 (1..=63)
  b.emit(Instruction::I64Const(64));
  b.emit(Instruction::LocalGet(locs.t_hi));
  b.emit(Instruction::I64Sub);
  b.emit(Instruction::LocalSet(locs.t_lo)); // 64 - shift (1..=63)
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::LocalGet(locs.t_hi));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::LocalGet(locs.t_lo));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::I64Or);
  b.emit(Instruction::LocalSet(locs.hi));
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::LocalGet(locs.t_hi));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalSet(locs.lo));
  b.emit(Instruction::LocalGet(locs.exp2));
  b.emit(Instruction::LocalGet(locs.shift));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::LocalSet(locs.exp2));
  b.emit(Instruction::End);
}

pub(super) fn rt_emit_u128_mul_by_5_step(b: &mut RuntimeFnBuilder, locs: &ParseFloatLocals) {
  // Ensure `(hi, lo) * 5 < 2^128` (`u128::MAX / 5 = 0x3333...`).
  b.emit(Instruction::Block(BlockType::Empty));
  b.emit(Instruction::Loop(BlockType::Empty));
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Const(0x3333_3333_3333_3333u64 as i64));
  b.emit(Instruction::I64LtU);
  b.emit(Instruction::BrIf(1));
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64And);
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::I64Ne);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::LocalSet(locs.sticky));
  b.emit(Instruction::End);
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Const(63));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::I64Or);
  b.emit(Instruction::LocalSet(locs.lo));
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::LocalSet(locs.hi));
  b.emit(Instruction::LocalGet(locs.exp2));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(locs.exp2));
  b.emit(Instruction::Br(0));
  b.emit(Instruction::End);
  b.emit(Instruction::End);

  // Multiply `(hi, lo)` by 5 (`((hi, lo) << 2) + (hi, lo)`).
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(2));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalSet(locs.t_lo));
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Const(2));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(62));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::I64Or);
  b.emit(Instruction::LocalSet(locs.t_hi));

  b.emit(Instruction::LocalGet(locs.t_lo));
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Add);
  b.emit(Instruction::LocalSet(locs.t2_lo));
  b.emit(Instruction::LocalGet(locs.t_hi));
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Add);
  b.emit(Instruction::LocalGet(locs.t2_lo));
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64LtU);
  b.emit(Instruction::I64ExtendI32U);
  b.emit(Instruction::I64Add);
  b.emit(Instruction::LocalSet(locs.hi));
  b.emit(Instruction::LocalGet(locs.t2_lo));
  b.emit(Instruction::LocalSet(locs.lo));
  b.emit(Instruction::LocalGet(locs.exp2));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(locs.exp2));
}

pub(super) fn rt_emit_u128_div_by_5_step(b: &mut RuntimeFnBuilder, locs: &ParseFloatLocals) {
  // Normalize `(hi, lo)` first so division retains full 128-bit precision.
  rt_emit_u128_normalize(b, locs);

  // Divide 128-bit `(hi, lo)` by 5 via 64/32-bit chunks: `(q_hi, q_lo)` and `rem` (0..=4).
  // Step 1: `hi / 5`.
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Const(5));
  b.emit(Instruction::I64RemU);
  b.emit(Instruction::LocalSet(locs.t2_hi)); // r0 in 0..=4
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Const(5));
  b.emit(Instruction::I64DivU);
  b.emit(Instruction::LocalSet(locs.hi)); // q_hi

  // Step 2: `((r0 << 32) | (lo >> 32)) / 5`.
  b.emit(Instruction::LocalGet(locs.t2_hi));
  b.emit(Instruction::I64Const(32));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(32));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::I64Or);
  b.emit(Instruction::LocalTee(locs.t_hi)); // num1
  b.emit(Instruction::I64Const(5));
  b.emit(Instruction::I64RemU);
  b.emit(Instruction::LocalSet(locs.t2_lo)); // r1 in 0..=4
  b.emit(Instruction::LocalGet(locs.t_hi));
  b.emit(Instruction::I64Const(5));
  b.emit(Instruction::I64DivU);
  b.emit(Instruction::I64Const(32));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalSet(locs.t_hi)); // q_mid << 32

  // Step 3: `((r1 << 32) | (lo & 0xFFFF_FFFF)) / 5`.
  b.emit(Instruction::LocalGet(locs.t2_lo));
  b.emit(Instruction::I64Const(32));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(0xFFFF_FFFFi64));
  b.emit(Instruction::I64And);
  b.emit(Instruction::I64Or);
  b.emit(Instruction::LocalTee(locs.t_lo)); // num2
  b.emit(Instruction::I64Const(5));
  b.emit(Instruction::I64RemU);
  b.emit(Instruction::I32WrapI64);
  b.emit(Instruction::LocalSet(locs.rem));
  b.emit(Instruction::LocalGet(locs.t_hi));
  b.emit(Instruction::LocalGet(locs.t_lo));
  b.emit(Instruction::I64Const(5));
  b.emit(Instruction::I64DivU);
  b.emit(Instruction::I64Or);
  b.emit(Instruction::LocalSet(locs.lo));

  // Factor of 1/2 from dividing by 10 = 5 * 2.
  b.emit(Instruction::LocalGet(locs.exp2));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::LocalSet(locs.exp2));

  // Shift exact fractional bits from `rem / 5` while restoring bit 63 of `hi`.
  b.emit(Instruction::Block(BlockType::Empty));
  b.emit(Instruction::Loop(BlockType::Empty));
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::I64LtS);
  b.emit(Instruction::BrIf(1));
  b.emit(Instruction::LocalGet(locs.rem));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Shl);
  b.emit(Instruction::LocalSet(locs.rem));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalSet(locs.digit));
  b.emit(Instruction::LocalGet(locs.rem));
  b.emit(Instruction::I32Const(5));
  b.emit(Instruction::I32GeS);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(locs.rem));
  b.emit(Instruction::I32Const(5));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::LocalSet(locs.rem));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::LocalSet(locs.digit));
  b.emit(Instruction::End);
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(63));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::I64Or);
  b.emit(Instruction::LocalSet(locs.hi));
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalGet(locs.digit));
  b.emit(Instruction::I64ExtendI32U);
  b.emit(Instruction::I64Or);
  b.emit(Instruction::LocalSet(locs.lo));
  b.emit(Instruction::LocalGet(locs.exp2));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::LocalSet(locs.exp2));
  b.emit(Instruction::Br(0));
  b.emit(Instruction::End);
  b.emit(Instruction::End);

  b.emit(Instruction::LocalGet(locs.rem));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::I32Ne);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::LocalSet(locs.sticky));
  b.emit(Instruction::End);
}

pub(super) fn rt_emit_u128_round_to_f64(b: &mut RuntimeFnBuilder, locs: &ParseFloatLocals, result: u32) {
  let mant = locs.t_hi;
  let extra_nonzero = locs.digit;
  let round_up = locs.rem;
  let exp2_cur = b.alloc_i32();

  b.emit(Instruction::LocalGet(locs.exp2));
  b.emit(Instruction::LocalSet(exp2_cur));

  b.emit(Instruction::LocalGet(exp2_cur));
  b.emit(Instruction::I32Const(1023));
  b.emit(Instruction::I32GtS);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::Else);
  b.emit(Instruction::LocalGet(exp2_cur));
  b.emit(Instruction::I32Const(-1022));
  b.emit(Instruction::I32GeS);
  b.emit(Instruction::If(BlockType::Empty));
  // Normal IEEE 754 binary64: round-to-nearest-even on top 53 bits of normalized `hi`.
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Const(11));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::LocalSet(mant));
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::I64Ne);
  b.emit(Instruction::LocalGet(locs.sticky));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::I32Ne);
  b.emit(Instruction::I32Or);
  b.emit(Instruction::LocalSet(extra_nonzero));
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Const(0x7FF));
  b.emit(Instruction::I64And);
  b.emit(Instruction::LocalTee(locs.t_lo));
  b.emit(Instruction::I64Const(0x400));
  b.emit(Instruction::I64GtU);
  b.emit(Instruction::LocalGet(locs.t_lo));
  b.emit(Instruction::I64Const(0x400));
  b.emit(Instruction::I64Eq);
  b.emit(Instruction::LocalGet(extra_nonzero));
  b.emit(Instruction::LocalGet(mant));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64And);
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::I64Ne);
  b.emit(Instruction::I32Or);
  b.emit(Instruction::I32And);
  b.emit(Instruction::I32Or);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(mant));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64Add);
  b.emit(Instruction::LocalSet(mant));
  b.emit(Instruction::LocalGet(mant));
  b.emit(Instruction::I64Const(53));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::I64Ne);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(mant));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::LocalSet(mant));
  b.emit(Instruction::LocalGet(exp2_cur));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(exp2_cur));
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::LocalGet(exp2_cur));
  b.emit(Instruction::I32Const(1023));
  b.emit(Instruction::I32GtS);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::Else);
  b.emit(Instruction::LocalGet(exp2_cur));
  b.emit(Instruction::I32Const(1023));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::I64ExtendI32U);
  b.emit(Instruction::I64Const(52));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::LocalGet(mant));
  b.emit(Instruction::I64Const(0x000F_FFFF_FFFF_FFFFi64));
  b.emit(Instruction::I64And);
  b.emit(Instruction::I64Or);
  b.emit(Instruction::F64ReinterpretI64);
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::End);
  b.emit(Instruction::Else);
  b.emit(Instruction::LocalGet(exp2_cur));
  b.emit(Instruction::I32Const(-1074));
  b.emit(Instruction::I32GeS);
  b.emit(Instruction::If(BlockType::Empty));
  // Subnormal IEEE 754 binary64: `total_shift` is strictly in 12..=63.
  b.emit(Instruction::I32Const(-1011));
  b.emit(Instruction::LocalGet(exp2_cur));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::I64ExtendI32U);
  b.emit(Instruction::LocalTee(locs.t2_hi)); // total_shift in 12..=63
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64Sub);
  b.emit(Instruction::LocalSet(locs.t2_lo)); // half_pos in 11..=62

  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::LocalGet(locs.t2_hi));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::LocalSet(mant));

  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::LocalGet(locs.t2_lo));
  b.emit(Instruction::I64Shl);
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64Sub);
  b.emit(Instruction::LocalSet(locs.t_lo)); // mask for bits below half

  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::LocalGet(locs.t_lo));
  b.emit(Instruction::I64And);
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::I64Ne);
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::I64Ne);
  b.emit(Instruction::I32Or);
  b.emit(Instruction::LocalGet(locs.sticky));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::I32Ne);
  b.emit(Instruction::I32Or);
  b.emit(Instruction::LocalSet(extra_nonzero));

  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::LocalGet(locs.t2_lo));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64And);
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::I64Ne);
  b.emit(Instruction::LocalGet(extra_nonzero));
  b.emit(Instruction::LocalGet(mant));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64And);
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::I64Ne);
  b.emit(Instruction::I32Or);
  b.emit(Instruction::I32And);
  b.emit(Instruction::LocalSet(round_up));
  b.emit(Instruction::LocalGet(round_up));
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(mant));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64Add);
  b.emit(Instruction::LocalSet(mant));
  b.emit(Instruction::End);
  b.emit(Instruction::LocalGet(mant));
  b.emit(Instruction::F64ReinterpretI64);
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::Else);
  b.emit(Instruction::LocalGet(exp2_cur));
  b.emit(Instruction::I32Const(-1075));
  b.emit(Instruction::I32Eq);
  b.emit(Instruction::If(BlockType::Empty));
  // Halfway to smallest subnormal `2^-1074`: round to even (0) only on exact tie.
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Const(0x7FFF_FFFF_FFFF_FFFFi64));
  b.emit(Instruction::I64And);
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::I64Ne);
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::I64Ne);
  b.emit(Instruction::I32Or);
  b.emit(Instruction::LocalGet(locs.sticky));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::I32Ne);
  b.emit(Instruction::I32Or);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::F64ReinterpretI64);
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::Else);
  b.emit(Instruction::F64Const(Ieee64::from(0.0f64)));
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::End);
  b.emit(Instruction::Else);
  b.emit(Instruction::F64Const(Ieee64::from(0.0f64)));
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::End);
}
