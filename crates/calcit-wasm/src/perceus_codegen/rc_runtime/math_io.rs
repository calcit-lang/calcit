//! Numeric, WASI I/O, closure/vtable trampoline, and global ref runtime builders.

use super::*;

pub(in crate::perceus_codegen) fn build_global_fn_wrapper(info: &UserFnInfo) -> Function {
  // Param 0: env_ptr (i32)
  // Params 1..=N: info.param_types (CallDynamic always passes Owned arguments)
  let has_borrowed = info.borrowed_heap_params.iter().any(|&b| b);
  let mut f = if has_borrowed {
    Function::new([(1, info.ret_type)])
  } else {
    Function::new([])
  };
  emit_fn_rc_drop(&mut f, 0);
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

pub(in crate::perceus_codegen) struct RtCallShiftReencoder {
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

pub(in crate::perceus_codegen) fn emit_rt_fn(code_sec: &mut CodeSection, f: Function, import_offset: u32) {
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

/// Replaces unreachable internal runtime helper bodies (`12..RUNTIME_FN_COUNT`, including
/// unused `$hamt_*`, math, and dispatch helpers) with minimal 2-op `unreachable; end` stubs
/// while preserving exact function indices across `TypeSection`, `FunctionSection`, and `NameSection`.
pub(in crate::perceus_codegen) fn prune_unreachable_rt_fns(
  code_sec: CodeSection,
  import_offset: u32,
  defined_fn_count: u32,
  elem_funcs: &[u32],
) -> CodeSection {
  let rt_count = RUNTIME_FN_COUNT as usize;
  if (defined_fn_count as usize) < rt_count {
    return code_sec;
  }
  let mut tmp_mod = Module::new();
  let mut tmp_ty = TypeSection::new();
  tmp_ty.ty().function([], []);
  let mut tmp_fn = FunctionSection::new();
  for _ in 0..defined_fn_count {
    tmp_fn.function(0);
  }
  tmp_mod.section(&tmp_ty);
  tmp_mod.section(&tmp_fn);
  tmp_mod.section(&code_sec);
  let bytes = tmp_mod.finish();

  let mut bodies = Vec::with_capacity(defined_fn_count as usize);
  for payload in wasmparser::Parser::new(0).parse_all(&bytes) {
    if let wasmparser::Payload::CodeSectionEntry(body) = payload.expect("valid emitted WASM CodeSection entry") {
      bodies.push(body);
    }
  }
  debug_assert_eq!(bodies.len(), defined_fn_count as usize);

  let always_keep_end = ((FN_STR_FROM_RODATA as usize) + 1).min(rt_count);
  let mut rt_edges: Vec<Vec<usize>> = vec![Vec::new(); rt_count];
  let mut reachable = vec![false; rt_count];
  let mut queue = std::collections::VecDeque::with_capacity(rt_count);

  for (slot, flag) in reachable.iter_mut().enumerate().take(always_keep_end) {
    *flag = true;
    queue.push_back(slot);
  }
  for &func_idx in elem_funcs {
    if let Some(slot) = func_idx.checked_sub(import_offset)
      && (slot as usize) < rt_count
      && !reachable[slot as usize]
    {
      reachable[slot as usize] = true;
      queue.push_back(slot as usize);
    }
  }

  for (def_slot, body) in bodies.iter().enumerate() {
    let mut ops = body.get_operators_reader().expect("valid WASM operators reader");
    while !ops.eof() {
      let target_idx = match ops.read().expect("valid WASM operator") {
        wasmparser::Operator::Call { function_index }
        | wasmparser::Operator::ReturnCall { function_index }
        | wasmparser::Operator::RefFunc { function_index } => Some(function_index),
        _ => None,
      };
      if let Some(func_idx) = target_idx
        && let Some(slot_u32) = func_idx.checked_sub(import_offset)
        && (slot_u32 as usize) < rt_count
      {
        let target = slot_u32 as usize;
        if def_slot < rt_count {
          rt_edges[def_slot].push(target);
        } else if !reachable[target] {
          reachable[target] = true;
          queue.push_back(target);
        }
      }
    }
  }

  while let Some(cur) = queue.pop_front() {
    for &next in &rt_edges[cur] {
      if !reachable[next] {
        reachable[next] = true;
        queue.push_back(next);
      }
    }
  }

  let mut stub_fn = Function::new([]);
  stub_fn.instruction(&Instruction::Unreachable);
  stub_fn.instruction(&Instruction::End);

  let mut out = CodeSection::new();
  for (def_slot, body) in bodies.into_iter().enumerate() {
    if def_slot < rt_count && !reachable[def_slot] {
      out.function(&stub_fn);
    } else {
      let mut passthrough = wasm_encoder::reencode::RoundtripReencoder;
      wasm_encoder::reencode::Reencode::parse_function_body(&mut passthrough, &mut out, body)
        .expect("reencode reachable WASM function body");
    }
  }
  out
}

pub(in crate::perceus_codegen) fn emit_scratch_literal_return(f: &mut Function, text: &[u8]) {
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
pub(in crate::perceus_codegen) fn build_rt_f64_to_str(number_format_idx: Option<u32>) -> Function {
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
pub(in crate::perceus_codegen) fn build_rt_pow_f64() -> Function {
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
    emit_fn_inc_i32(&mut f, 3);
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

    emit_fn_inc_i32(&mut f, 4);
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
pub(in crate::perceus_codegen) fn build_rt_wasi_write_all(wasi_enabled: bool) -> Function {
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

/// Pure-WASM IEEE-754 `sin(x)` (`is_cos == false`) / `cos(x)` (`is_cos == true`).
/// Range-reduces `x` to `[-pi/2, pi/2]` and evaluates an 18th-order Taylor polynomial.
pub(in crate::perceus_codegen) fn build_rt_trig_f64(is_cos: bool) -> Function {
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

pub(in crate::perceus_codegen) fn build_dyn_vtable_trampoline(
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
          CalcitTypeAnnotation::BufList(_) => {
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

pub(in crate::perceus_codegen) fn build_global_refs_init_fn(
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

pub(in crate::perceus_codegen) fn build_global_refs_drop_fn(registry: &TypeRegistry, import_offset: u32) -> Function {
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
