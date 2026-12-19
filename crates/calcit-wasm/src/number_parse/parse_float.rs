//! Main IEEE-754 float parser operating on a linear-memory UTF-8 slice.

use wasm_encoder::{BlockType, Ieee64, Instruction, ValType};

use crate::compiled_fn::{CompiledFn, RuntimeFnBuilder, emit_is_ws_check, mem_arg_byte, mem_arg_f64};

use super::u128_ops::{
  ParseFloatLocals, rt_emit_u128_decimal_digit, rt_emit_u128_div_by_5_step, rt_emit_u128_mul_by_5_step, rt_emit_u128_normalize,
  rt_emit_u128_round_to_f64,
};

pub(super) fn build_rt_parse_float_from_slice(parse_float_exact_idx: u32) -> CompiledFn {
  build_rt_parse_float_impl(parse_float_exact_idx, true)
}

fn build_rt_parse_float_impl(parse_float_exact_idx: u32, raw_slice: bool) -> CompiledFn {
  let params = if raw_slice {
    vec![ValType::I32, ValType::I32]
  } else {
    vec![ValType::F64]
  };
  let mut b = RuntimeFnBuilder::new(params.len() as u32);
  let ptr = b.alloc_i32();
  let byte_len = b.alloc_i32();
  let content = b.alloc_i32();
  let i = b.alloc_i32();
  let num_start_i = b.alloc_i32();
  let is_neg = b.alloc_i32();
  let ch = b.alloc_i32();
  let result = b.alloc_f64();
  let result_hi = b.alloc_f64();
  let exp_val = b.alloc_i32();
  let exp_neg = b.alloc_i32();
  let explicit_exp = b.alloc_i32();
  let is_special = b.alloc_i32();
  let scale_steps = b.alloc_i32();
  let locs = ParseFloatLocals {
    hi: b.alloc_i64(),
    lo: b.alloc_i64(),
    tz_count: b.alloc_i32(),
    sig_digits: b.alloc_i32(),
    sticky: b.alloc_i32(),
    exp10: b.alloc_i32(),
    exp2: b.alloc_i32(),
    digit: b.alloc_i32(),
    t_lo: b.alloc_i64(),
    t_hi: b.alloc_i64(),
    t2_lo: b.alloc_i64(),
    t2_hi: b.alloc_i64(),
    rem: b.alloc_i32(),
    shift: b.alloc_i32(),
  };

  if raw_slice {
    b.emit(Instruction::LocalGet(0));
    b.emit(Instruction::LocalSet(content));
    b.emit(Instruction::LocalGet(1));
    b.emit(Instruction::LocalSet(byte_len));
  } else {
    b.emit(Instruction::LocalGet(0));
    b.emit(Instruction::I32TruncF64U);
    b.emit(Instruction::LocalSet(ptr));
    b.emit(Instruction::LocalGet(ptr));
    b.emit(Instruction::F64Load(mem_arg_f64(0)));
    b.emit(Instruction::I32TruncF64U);
    b.emit(Instruction::LocalSet(byte_len));
    b.emit(Instruction::LocalGet(ptr));
    b.emit(Instruction::I32Const(8));
    b.emit(Instruction::I32Add);
    b.emit(Instruction::LocalSet(content));
  }
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalSet(i));

  // Skip leading whitespace.
  b.emit(Instruction::Block(BlockType::Empty));
  b.emit(Instruction::Loop(BlockType::Empty));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::LocalGet(byte_len));
  b.emit(Instruction::I32GeU);
  b.emit(Instruction::BrIf(1));
  b.emit(Instruction::LocalGet(content));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::I32Load8U(mem_arg_byte(0)));
  b.emit(Instruction::LocalSet(ch));
  emit_is_ws_check(&mut b.instructions, ch);
  b.emit(Instruction::I32Eqz);
  b.emit(Instruction::BrIf(1));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(i));
  b.emit(Instruction::Br(0));
  b.emit(Instruction::End);
  b.emit(Instruction::End);

  // Optional sign.
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalSet(is_neg));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::LocalGet(byte_len));
  b.emit(Instruction::I32LtU);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(content));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::I32Load8U(mem_arg_byte(0)));
  b.emit(Instruction::LocalSet(ch));
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'-' as i32));
  b.emit(Instruction::I32Eq);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::LocalSet(is_neg));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(i));
  b.emit(Instruction::Else);
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'+' as i32));
  b.emit(Instruction::I32Eq);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(i));
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::End);

  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::LocalSet(num_start_i));
  b.emit(Instruction::F64Const(Ieee64::from(0.0f64)));
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::LocalSet(locs.hi));
  b.emit(Instruction::I64Const(0));
  b.emit(Instruction::LocalSet(locs.lo));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalSet(locs.tz_count));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalSet(locs.sig_digits));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalSet(locs.sticky));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalSet(locs.exp10));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalSet(explicit_exp));
  b.emit(Instruction::I32Const(127));
  b.emit(Instruction::LocalSet(locs.exp2));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalSet(is_special));

  // `inf` / `infinity` / `nan` spellings (validated by __rt_parse_float_valid).
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::LocalGet(byte_len));
  b.emit(Instruction::I32LtU);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(content));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::I32Load8U(mem_arg_byte(0)));
  b.emit(Instruction::I32Const(0x20));
  b.emit(Instruction::I32Or);
  b.emit(Instruction::LocalSet(ch));
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'i' as i32));
  b.emit(Instruction::I32Eq);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::LocalSet(is_special));
  b.emit(Instruction::LocalGet(byte_len));
  b.emit(Instruction::LocalSet(i));
  b.emit(Instruction::End);
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'n' as i32));
  b.emit(Instruction::I32Eq);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::F64Const(Ieee64::from(f64::NAN)));
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::LocalSet(is_special));
  b.emit(Instruction::LocalGet(byte_len));
  b.emit(Instruction::LocalSet(i));
  b.emit(Instruction::End);
  b.emit(Instruction::End);

  // Integer digits accumulated in unsigned 128-bit significand (up to 38 significant digits).
  b.emit(Instruction::Block(BlockType::Empty));
  b.emit(Instruction::Loop(BlockType::Empty));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::LocalGet(byte_len));
  b.emit(Instruction::I32GeU);
  b.emit(Instruction::BrIf(1));
  b.emit(Instruction::LocalGet(content));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::I32Load8U(mem_arg_byte(0)));
  b.emit(Instruction::LocalSet(ch));
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'0' as i32));
  b.emit(Instruction::I32LtU);
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'9' as i32));
  b.emit(Instruction::I32GtU);
  b.emit(Instruction::I32Or);
  b.emit(Instruction::BrIf(1));
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'0' as i32));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::LocalSet(locs.digit));
  rt_emit_u128_decimal_digit(&mut b, &locs, false);
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(i));
  b.emit(Instruction::Br(0));
  b.emit(Instruction::End);
  b.emit(Instruction::End);

  // Optional fractional part.
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::LocalGet(byte_len));
  b.emit(Instruction::I32LtU);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(content));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::I32Load8U(mem_arg_byte(0)));
  b.emit(Instruction::I32Const(b'.' as i32));
  b.emit(Instruction::I32Eq);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(i));
  b.emit(Instruction::Block(BlockType::Empty));
  b.emit(Instruction::Loop(BlockType::Empty));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::LocalGet(byte_len));
  b.emit(Instruction::I32GeU);
  b.emit(Instruction::BrIf(1));
  b.emit(Instruction::LocalGet(content));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::I32Load8U(mem_arg_byte(0)));
  b.emit(Instruction::LocalSet(ch));
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'0' as i32));
  b.emit(Instruction::I32LtU);
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'9' as i32));
  b.emit(Instruction::I32GtU);
  b.emit(Instruction::I32Or);
  b.emit(Instruction::BrIf(1));
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'0' as i32));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::LocalSet(locs.digit));
  rt_emit_u128_decimal_digit(&mut b, &locs, true);
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(i));
  b.emit(Instruction::Br(0));
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::End);

  // Optional decimal exponent: e|E [+-]? digits.
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::LocalGet(byte_len));
  b.emit(Instruction::I32LtU);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(content));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::I32Load8U(mem_arg_byte(0)));
  b.emit(Instruction::I32Const(0x20));
  b.emit(Instruction::I32Or);
  b.emit(Instruction::I32Const(b'e' as i32));
  b.emit(Instruction::I32Eq);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(i));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalSet(exp_neg));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalSet(exp_val));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::LocalGet(byte_len));
  b.emit(Instruction::I32LtU);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(content));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::I32Load8U(mem_arg_byte(0)));
  b.emit(Instruction::LocalSet(ch));
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'-' as i32));
  b.emit(Instruction::I32Eq);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::LocalSet(exp_neg));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(i));
  b.emit(Instruction::Else);
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'+' as i32));
  b.emit(Instruction::I32Eq);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(i));
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::Block(BlockType::Empty));
  b.emit(Instruction::Loop(BlockType::Empty));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::LocalGet(byte_len));
  b.emit(Instruction::I32GeU);
  b.emit(Instruction::BrIf(1));
  b.emit(Instruction::LocalGet(content));
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::I32Load8U(mem_arg_byte(0)));
  b.emit(Instruction::LocalSet(ch));
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'0' as i32));
  b.emit(Instruction::I32LtU);
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'9' as i32));
  b.emit(Instruction::I32GtU);
  b.emit(Instruction::I32Or);
  b.emit(Instruction::BrIf(1));
  b.emit(Instruction::LocalGet(exp_val));
  b.emit(Instruction::I32Const(10_000_000));
  b.emit(Instruction::I32LtS);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(exp_val));
  b.emit(Instruction::I32Const(10));
  b.emit(Instruction::I32Mul);
  b.emit(Instruction::LocalGet(ch));
  b.emit(Instruction::I32Const(b'0' as i32));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(exp_val));
  b.emit(Instruction::End);
  b.emit(Instruction::LocalGet(i));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(i));
  b.emit(Instruction::Br(0));
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::LocalGet(exp_neg));
  b.emit(Instruction::If(BlockType::Result(ValType::I32)));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalGet(exp_val));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::Else);
  b.emit(Instruction::LocalGet(exp_val));
  b.emit(Instruction::End);
  b.emit(Instruction::LocalTee(explicit_exp));
  b.emit(Instruction::LocalGet(locs.exp10));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(locs.exp10));
  b.emit(Instruction::End);
  b.emit(Instruction::End);

  // Convert accumulated 128-bit significand and scale by 10^exp10, then round once to f64.
  b.emit(Instruction::LocalGet(is_special));
  b.emit(Instruction::I32Eqz);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64Eqz);
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Eqz);
  b.emit(Instruction::I32And);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::F64Const(Ieee64::from(0.0f64)));
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::Else);
  b.emit(Instruction::LocalGet(locs.exp10));
  b.emit(Instruction::I32Const(315));
  b.emit(Instruction::I32GtS);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::F64Const(Ieee64::from(f64::INFINITY)));
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::Else);
  b.emit(Instruction::LocalGet(locs.exp10));
  b.emit(Instruction::I32Const(-370));
  b.emit(Instruction::I32LtS);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::F64Const(Ieee64::from(0.0f64)));
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::Else);
  b.emit(Instruction::LocalGet(locs.exp10));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::I32GtS);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(locs.exp10));
  b.emit(Instruction::LocalSet(scale_steps));
  b.emit(Instruction::Block(BlockType::Empty));
  b.emit(Instruction::Loop(BlockType::Empty));
  b.emit(Instruction::LocalGet(scale_steps));
  b.emit(Instruction::I32Eqz);
  b.emit(Instruction::BrIf(1));
  rt_emit_u128_mul_by_5_step(&mut b, &locs);
  b.emit(Instruction::LocalGet(scale_steps));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::LocalSet(scale_steps));
  b.emit(Instruction::Br(0));
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::Else);
  b.emit(Instruction::LocalGet(locs.exp10));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::I32LtS);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalGet(locs.exp10));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::LocalSet(scale_steps));
  b.emit(Instruction::Block(BlockType::Empty));
  b.emit(Instruction::Loop(BlockType::Empty));
  b.emit(Instruction::LocalGet(scale_steps));
  b.emit(Instruction::I32Eqz);
  b.emit(Instruction::BrIf(1));
  rt_emit_u128_div_by_5_step(&mut b, &locs);
  b.emit(Instruction::LocalGet(scale_steps));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Sub);
  b.emit(Instruction::LocalSet(scale_steps));
  b.emit(Instruction::Br(0));
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  rt_emit_u128_normalize(&mut b, &locs);
  rt_emit_u128_round_to_f64(&mut b, &locs, result);
  b.emit(Instruction::LocalGet(locs.sticky));
  b.emit(Instruction::If(BlockType::Empty));
  // Bound accumulated truncation/scaling error: check whether `V_computed + 65536 ULP_lo`
  // could cross an f64 rounding midpoint, and fall back to exact big-integer comparison if so.
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64Const(65_536));
  b.emit(Instruction::I64Add);
  b.emit(Instruction::LocalSet(locs.t_lo));
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::LocalGet(locs.t_lo));
  b.emit(Instruction::LocalGet(locs.lo));
  b.emit(Instruction::I64LtU);
  b.emit(Instruction::I64ExtendI32U);
  b.emit(Instruction::I64Add);
  b.emit(Instruction::LocalSet(locs.t_hi));
  b.emit(Instruction::LocalGet(locs.t_hi));
  b.emit(Instruction::LocalGet(locs.hi));
  b.emit(Instruction::I64LtU);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::I64Const(0x8000_0000_0000_0000u64 as i64));
  b.emit(Instruction::LocalSet(locs.hi));
  b.emit(Instruction::LocalGet(locs.t_lo));
  b.emit(Instruction::I64Const(1));
  b.emit(Instruction::I64ShrU);
  b.emit(Instruction::LocalSet(locs.lo));
  b.emit(Instruction::LocalGet(locs.exp2));
  b.emit(Instruction::I32Const(1));
  b.emit(Instruction::I32Add);
  b.emit(Instruction::LocalSet(locs.exp2));
  b.emit(Instruction::Else);
  b.emit(Instruction::LocalGet(locs.t_hi));
  b.emit(Instruction::LocalSet(locs.hi));
  b.emit(Instruction::LocalGet(locs.t_lo));
  b.emit(Instruction::LocalSet(locs.lo));
  b.emit(Instruction::End);
  b.emit(Instruction::I32Const(0));
  b.emit(Instruction::LocalSet(locs.sticky));
  rt_emit_u128_round_to_f64(&mut b, &locs, result_hi);
  b.emit(Instruction::LocalGet(result));
  b.emit(Instruction::I64ReinterpretF64);
  b.emit(Instruction::LocalGet(result_hi));
  b.emit(Instruction::I64ReinterpretF64);
  b.emit(Instruction::I64Ne);
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(content));
  b.emit(Instruction::LocalGet(byte_len));
  b.emit(Instruction::LocalGet(num_start_i));
  b.emit(Instruction::LocalGet(explicit_exp));
  b.emit(Instruction::LocalGet(result));
  b.emit(Instruction::I64ReinterpretF64);
  b.emit(Instruction::Call(parse_float_exact_idx));
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::End);
  b.emit(Instruction::End);

  // Apply sign.
  b.emit(Instruction::LocalGet(is_neg));
  b.emit(Instruction::If(BlockType::Empty));
  b.emit(Instruction::LocalGet(result));
  b.emit(Instruction::F64Neg);
  b.emit(Instruction::LocalSet(result));
  b.emit(Instruction::End);

  b.emit(Instruction::LocalGet(result));
  b.finish(params, vec![ValType::F64])
}
