//! Strict float syntax validator matching native `str::parse::<f64>`.

use wasm_encoder::{BlockType, Instruction, ValType};

use crate::compiled_fn::{CompiledFn, mem_arg_byte, mem_arg_f64};

/// `__rt_parse_float_valid(s: f64) → f64`
///
/// Returns 1.0 when the whole text is a float literal accepted by native
/// `str::parse::<f64>`: optional sign, then `inf` / `infinity` / `nan` in any
/// case, or digits with an optional fraction (at least one digit overall) and
/// an optional exponent with at least one digit. No surrounding whitespace.
#[allow(clippy::vec_init_then_push)]
pub(super) fn build_rt_parse_float_valid_from_slice() -> CompiledFn {
  build_rt_parse_float_valid_impl(true)
}

fn build_rt_parse_float_valid_impl(raw_slice: bool) -> CompiledFn {
  // Input string or raw slice; slots 2 through 8 share the same meaning in both forms.
  let mut b: Vec<Instruction> = Vec::new();
  let byte_at_i = |b: &mut Vec<Instruction<'static>>| {
    b.push(Instruction::LocalGet(3));
    b.push(Instruction::LocalGet(4));
    b.push(Instruction::I32Add);
    b.push(Instruction::I32Load8U(mem_arg_byte(0)));
    b.push(Instruction::LocalSet(5));
  };
  let inc_i = |b: &mut Vec<Instruction<'static>>| {
    b.push(Instruction::LocalGet(4));
    b.push(Instruction::I32Const(1));
    b.push(Instruction::I32Add);
    b.push(Instruction::LocalSet(4));
  };
  // Consume ASCII digits, counting them in `counter`.
  let digit_loop = |b: &mut Vec<Instruction<'static>>, counter: u32| {
    b.push(Instruction::Block(BlockType::Empty));
    b.push(Instruction::Loop(BlockType::Empty));
    b.push(Instruction::LocalGet(4));
    b.push(Instruction::LocalGet(2));
    b.push(Instruction::I32GeU);
    b.push(Instruction::BrIf(1));
    b.push(Instruction::LocalGet(3));
    b.push(Instruction::LocalGet(4));
    b.push(Instruction::I32Add);
    b.push(Instruction::I32Load8U(mem_arg_byte(0)));
    b.push(Instruction::LocalSet(5));
    b.push(Instruction::LocalGet(5));
    b.push(Instruction::I32Const(b'0' as i32));
    b.push(Instruction::I32LtU);
    b.push(Instruction::BrIf(1));
    b.push(Instruction::LocalGet(5));
    b.push(Instruction::I32Const(b'9' as i32));
    b.push(Instruction::I32GtU);
    b.push(Instruction::BrIf(1));
    b.push(Instruction::LocalGet(counter));
    b.push(Instruction::I32Const(1));
    b.push(Instruction::I32Add);
    b.push(Instruction::LocalSet(counter));
    b.push(Instruction::LocalGet(4));
    b.push(Instruction::I32Const(1));
    b.push(Instruction::I32Add);
    b.push(Instruction::LocalSet(4));
    b.push(Instruction::Br(0));
    b.push(Instruction::End);
    b.push(Instruction::End);
  };

  if raw_slice {
    b.push(Instruction::LocalGet(0));
    b.push(Instruction::LocalSet(3));
    b.push(Instruction::LocalGet(1));
    b.push(Instruction::LocalSet(2));
  } else {
    b.push(Instruction::LocalGet(0));
    b.push(Instruction::I32TruncF64U);
    b.push(Instruction::LocalSet(1));
    b.push(Instruction::LocalGet(1));
    b.push(Instruction::F64Load(mem_arg_f64(0)));
    b.push(Instruction::I32TruncF64U);
    b.push(Instruction::LocalSet(2));
    b.push(Instruction::LocalGet(1));
    b.push(Instruction::I32Const(8));
    b.push(Instruction::I32Add);
    b.push(Instruction::LocalSet(3));
  }
  b.push(Instruction::I32Const(0));
  b.push(Instruction::LocalSet(4));
  b.push(Instruction::I32Const(0));
  b.push(Instruction::LocalSet(7));
  b.push(Instruction::I32Const(0));
  b.push(Instruction::LocalSet(6));
  b.push(Instruction::I32Const(0));
  b.push(Instruction::LocalSet(8));

  // optional sign
  b.push(Instruction::LocalGet(4));
  b.push(Instruction::LocalGet(2));
  b.push(Instruction::I32LtU);
  b.push(Instruction::If(BlockType::Empty));
  byte_at_i(&mut b);
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I32Const(b'-' as i32));
  b.push(Instruction::I32Eq);
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I32Const(b'+' as i32));
  b.push(Instruction::I32Eq);
  b.push(Instruction::I32Or);
  b.push(Instruction::If(BlockType::Empty));
  inc_i(&mut b);
  b.push(Instruction::End);
  b.push(Instruction::End);

  // Case-insensitive spellings: the rest must equal one word exactly.
  // Local 6 doubles as the "special matched" flag until the numeric path starts.
  for word in ["inf", "infinity", "nan"] {
    // matched = (len - i == word.len())
    b.push(Instruction::LocalGet(2));
    b.push(Instruction::LocalGet(4));
    b.push(Instruction::I32Sub);
    b.push(Instruction::I32Const(word.len() as i32));
    b.push(Instruction::I32Eq);
    b.push(Instruction::If(BlockType::Empty));
    for (k, ch) in word.bytes().enumerate() {
      // if (content[i + k] | 0x20) != ch then mismatch
      b.push(Instruction::LocalGet(3));
      b.push(Instruction::LocalGet(4));
      b.push(Instruction::I32Add);
      b.push(Instruction::I32Load8U(mem_arg_byte(k as u64)));
      b.push(Instruction::I32Const(0x20));
      b.push(Instruction::I32Or);
      b.push(Instruction::I32Const(ch as i32));
      b.push(Instruction::I32Ne);
      b.push(Instruction::If(BlockType::Empty));
      b.push(Instruction::I32Const(-1));
      b.push(Instruction::LocalSet(8));
      b.push(Instruction::End);
    }
    // local 8 stays 0 when every byte matched
    b.push(Instruction::LocalGet(8));
    b.push(Instruction::I32Eqz);
    b.push(Instruction::If(BlockType::Empty));
    b.push(Instruction::I32Const(1));
    b.push(Instruction::LocalSet(7));
    b.push(Instruction::End);
    b.push(Instruction::I32Const(0));
    b.push(Instruction::LocalSet(8));
    b.push(Instruction::End);
  }

  // Numeric path only when no spelling matched.
  b.push(Instruction::LocalGet(7));
  b.push(Instruction::I32Eqz);
  b.push(Instruction::If(BlockType::Empty));
  digit_loop(&mut b, 6);
  // optional fraction
  b.push(Instruction::LocalGet(4));
  b.push(Instruction::LocalGet(2));
  b.push(Instruction::I32LtU);
  b.push(Instruction::If(BlockType::Empty));
  byte_at_i(&mut b);
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I32Const(b'.' as i32));
  b.push(Instruction::I32Eq);
  b.push(Instruction::If(BlockType::Empty));
  inc_i(&mut b);
  digit_loop(&mut b, 6);
  b.push(Instruction::End);
  b.push(Instruction::End);
  // at least one mantissa digit
  b.push(Instruction::LocalGet(6));
  b.push(Instruction::If(BlockType::Empty));
  // ok = 1 unless a malformed exponent follows
  b.push(Instruction::I32Const(1));
  b.push(Instruction::LocalSet(7));
  b.push(Instruction::LocalGet(4));
  b.push(Instruction::LocalGet(2));
  b.push(Instruction::I32LtU);
  b.push(Instruction::If(BlockType::Empty));
  byte_at_i(&mut b);
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I32Const(0x20));
  b.push(Instruction::I32Or);
  b.push(Instruction::I32Const(b'e' as i32));
  b.push(Instruction::I32Eq);
  b.push(Instruction::If(BlockType::Empty));
  inc_i(&mut b);
  b.push(Instruction::LocalGet(4));
  b.push(Instruction::LocalGet(2));
  b.push(Instruction::I32LtU);
  b.push(Instruction::If(BlockType::Empty));
  byte_at_i(&mut b);
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I32Const(b'-' as i32));
  b.push(Instruction::I32Eq);
  b.push(Instruction::LocalGet(5));
  b.push(Instruction::I32Const(b'+' as i32));
  b.push(Instruction::I32Eq);
  b.push(Instruction::I32Or);
  b.push(Instruction::If(BlockType::Empty));
  inc_i(&mut b);
  b.push(Instruction::End);
  b.push(Instruction::End);
  digit_loop(&mut b, 8);
  b.push(Instruction::LocalGet(8));
  b.push(Instruction::I32Eqz);
  b.push(Instruction::If(BlockType::Empty));
  b.push(Instruction::I32Const(0));
  b.push(Instruction::LocalSet(7));
  b.push(Instruction::End);
  b.push(Instruction::End);
  b.push(Instruction::End);
  // the whole text must be consumed
  b.push(Instruction::LocalGet(4));
  b.push(Instruction::LocalGet(2));
  b.push(Instruction::I32Ne);
  b.push(Instruction::If(BlockType::Empty));
  b.push(Instruction::I32Const(0));
  b.push(Instruction::LocalSet(7));
  b.push(Instruction::End);
  b.push(Instruction::End); // end if digits
  b.push(Instruction::End); // end numeric path

  b.push(Instruction::LocalGet(7));
  b.push(Instruction::F64ConvertI32U);

  CompiledFn {
    params: if raw_slice {
      vec![ValType::I32, ValType::I32]
    } else {
      vec![ValType::F64]
    },
    results: vec![ValType::F64],
    locals: vec![ValType::I32; if raw_slice { 7 } else { 8 }],
    instructions: b,
  }
}
